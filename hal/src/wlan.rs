// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! WLAN through a USB stick (docs/wlan.md): the client side of wpa_supplicant's control socket and the parsers
//! of its answers. `/bin/oos-wlan` loads the driver and runs wpa_supplicant and DHCP; this module asks it for networks
//! and tells it which one to join. The configuration is wpa_supplicant's own file in RAM, written by its SAVE_CONFIG;
//! `Ctrl::save` then puts it on the data partition in one step.
//!
//! Only the hexadecimal forms reach wpa_supplicant (SSID bytes, the 256-bit key derived here, a WPA3 password), so no
//! name or password can break out of a command or of the saved file. The password itself is stored only for a WPA3
//! network: SAE proves the password in every handshake, there is no derived key that would do.

mod monitor;
pub use monitor::Monitor;

use crate::update::hash::{sha1, unhex};
use std::io;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fsutil::{self, DirSync, Opts};

/// The interface the stick's driver creates.
pub const IFACE: &str = "wlan0";
/// wpa_supplicant's control socket of `IFACE`.
pub const CTRL: &str = "/run/wpa_supplicant/wlan0";
/// wpa_supplicant's file in RAM: `/bin/oos-wlan` copies the saved one there at the first start of a boot.
pub const RAM_CONF: &str = "/run/oos-wlan/wpa_supplicant.conf";
/// The data partition, and the saved file in it that the next boot starts from (`/bin/oos-wlan` reads the same).
pub const DATA: &str = "/oos";
pub const SAVED_CONF: &str = "wlan/wpa_supplicant.conf";
/// wpa_supplicant 2.11 cuts an answer to LIST_NETWORKS after the last whole line that fits in 4096 bytes; a line is
/// shorter than `LINE_MAX` (an escaped SSID of 32 bytes is at most 128), so a longer answer may have more after it.
const REPLY: usize = 4096;
const LINE_MAX: usize = 256;
/// Pages of LIST_NETWORKS at most, so a peer that never ends its list cannot keep the caller here.
const PAGES: usize = 64;
/// A password has 8 to 63 characters (IEEE 802.11i passphrase).
pub const PASS_LEN: (usize, usize) = (8, 63);
/// An SSID has at most 32 bytes.
pub const SSID_MAX: usize = 32;

/// How a network wants to be joined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    /// WPA or WPA2 personal, also a WPA2/WPA3 mixed network
    Psk,
    /// WPA3 personal only (SAE)
    Sae,
    /// not supported here: enterprise, WEP, OWE
    Other(&'static str),
}

impl Security {
    pub fn of(flags: &str) -> Security {
        if flags.contains("PSK") {
            Security::Psk
        } else if flags.contains("-SAE") || flags.contains("+SAE") {
            // SAE or SAE-EXT-KEY among the key managements (`WPA2-SAE+SAE-EXT-KEY-CCMP`), not only `FT/SAE`
            Security::Sae
        } else if flags.contains("SAE") {
            // fast transition only: not built into wpa_supplicant
            Security::Other("WPA3 FT")
        } else if flags.contains("EAP") {
            Security::Other("enterprise")
        } else if flags.contains("WEP") {
            Security::Other("WEP")
        } else if flags.contains("OWE") {
            Security::Other("OWE")
        } else {
            Security::Open
        }
    }
}

/// One network of a scan: the strongest access point of its name.
#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    pub ssid: Vec<u8>,
    pub signal: i32,
    pub freq: u32,
    pub security: Security,
}

impl Net {
    pub fn name(&self) -> String {
        name(&self.ssid)
    }
}

/// An SSID for the screen (it is bytes, not always UTF-8).
pub fn name(ssid: &[u8]) -> String {
    String::from_utf8_lossy(ssid).chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

/// A saved network.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub id: u32,
    pub ssid: Vec<u8>,
    /// wpa_supplicant gave up on it for now: mostly a wrong password
    pub temp_disabled: bool,
    pub disabled: bool,
}

/// The answer to STATUS.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub state: String,
    pub ssid: Vec<u8>,
    pub ip: String,
    pub mac: String,
    pub freq: u32,
}

impl Status {
    pub fn connected(&self) -> bool {
        self.state == "COMPLETED"
    }
}

/// Undoes wpa_supplicant's `printf_encode`: SSIDs arrive with \\, \", \n, \r, \t, \e and \xNN escapes.
pub fn unescape(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' || i + 1 == b.len() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        i += 2;
        match b[i - 1] {
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'e' => out.push(0x1b),
            b'x' => {
                let d = b[i..].iter().take(2).take_while(|c| c.is_ascii_hexdigit()).count();
                match unhex(&format!("{:0>2}", &s[i..i + d])) {
                    Some(v) if d > 0 => out.extend(v),
                    _ => out.push(b'x'),
                }
                i += d;
            }
            c => out.push(c),
        }
    }
    out
}

/// SCAN_RESULTS (`bssid  frequency  signal  flags  ssid`, tab separated, a header line): one entry per name, strongest
/// first. Hidden networks (no name) are left out.
pub fn parse_scan(t: &str) -> Vec<Net> {
    let mut v: Vec<Net> = Vec::new();
    for l in t.lines().skip(1) {
        let f: Vec<&str> = l.splitn(5, '\t').collect();
        let [_, freq, signal, flags, ssid] = f[..] else { continue };
        let (Ok(freq), Ok(signal)) = (freq.parse::<u32>(), signal.parse::<i32>()) else { continue };
        let ssid = unescape(ssid);
        if ssid.is_empty() || ssid.iter().all(|c| *c == 0) || ssid.len() > SSID_MAX {
            continue;
        }
        let n = Net { ssid, signal, freq, security: Security::of(flags) };
        match v.iter_mut().find(|x| x.ssid == n.ssid) {
            Some(o) if o.signal < n.signal => *o = n,
            Some(_) => {}
            None => v.push(n),
        }
    }
    v.sort_by(|a, b| b.signal.cmp(&a.signal).then_with(|| a.ssid.cmp(&b.ssid)));
    v
}

/// LIST_NETWORKS (`id  ssid  bssid  flags`, tab separated, a header line).
pub fn parse_networks(t: &str) -> Vec<Saved> {
    t.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.splitn(4, '\t').collect();
            let id = f.first()?.parse().ok()?;
            let flags = f.get(3).copied().unwrap_or("");
            Some(Saved {
                id,
                ssid: unescape(f.get(1)?),
                temp_disabled: flags.contains("TEMP-DISABLED"),
                disabled: flags.contains("[DISABLED]"),
            })
        })
        .collect()
}

/// STATUS (`key=value` lines).
pub fn parse_status(t: &str) -> Status {
    let mut s = Status::default();
    for (_, _, kv) in crate::key_value_lines(t, |l| l) {
        match kv {
            Some(("wpa_state", v)) => s.state = v.into(),
            Some(("ssid", v)) => s.ssid = unescape(v),
            Some(("ip_address", v)) => s.ip = v.into(),
            Some(("address", v)) => s.mac = v.into(),
            Some(("freq", v)) => s.freq = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    s
}

/// RSSI of SIGNAL_POLL in dBm.
pub fn parse_signal(t: &str) -> Option<i32> {
    t.lines().find_map(|l| l.strip_prefix("RSSI=")?.trim().parse().ok())
}

fn hmac_sha1(key: &[u8], msg: &[&[u8]]) -> [u8; 20] {
    // a key longer than the block goes through the hash first (RFC 2104); the longest here is 63 bytes
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..20].copy_from_slice(&sha1(&[key]));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let ipad = k.map(|b| b ^ 0x36);
    let opad = k.map(|b| b ^ 0x5c);
    let mut parts: Vec<&[u8]> = vec![&ipad];
    parts.extend_from_slice(msg);
    let inner = sha1(&parts);
    sha1(&[&opad, &inner])
}

/// The 256-bit key of a passphrase: PBKDF2-HMAC-SHA1, 4096 rounds, the SSID as salt (IEEE 802.11i H.4).
pub fn psk(pass: &str, ssid: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (block, chunk) in out.chunks_mut(20).enumerate() {
        let n = (block as u32 + 1).to_be_bytes();
        let mut u = hmac_sha1(pass.as_bytes(), &[ssid, &n]);
        let mut t = u;
        for _ in 1..4096 {
            u = hmac_sha1(pass.as_bytes(), &[&u]);
            t.iter_mut().zip(u).for_each(|(a, b)| *a ^= b);
        }
        chunk.copy_from_slice(&t[..chunk.len()]);
    }
    out
}

/// Lower-case hex of bytes (the SSID and key form of wpa_supplicant).
pub use crate::update::hash::hex;

/// What is wrong with a password (printable ASCII of 8 to 63 characters), None when it is fine.
pub fn pass_problem(p: &str) -> Option<String> {
    let n = p.chars().count();
    if n < PASS_LEN.0 || n > PASS_LEN.1 {
        return Some(format!("A password has {} to {} characters", PASS_LEN.0, PASS_LEN.1));
    }
    if !p.chars().all(|c| (' '..='~').contains(&c)) {
        return Some("Only plain ASCII characters".into());
    }
    None
}

/// What a new network is joined with (`Ctrl::add`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key<'a> {
    Open,
    /// WPA/WPA2 personal: the key of `psk`
    Psk(&'a [u8; 32]),
    /// WPA3 personal (SAE, also its Wi-Fi 7 form SAE-EXT-KEY): the password itself, with management frame protection
    /// required as WPA3 asks
    Sae(&'a str),
}

/// Access points of a BSS listing at most, so a peer that never ends its list cannot keep the caller here.
const BSS_MAX: usize = 512;

/// One open control connection.
pub struct Ctrl {
    sock: UnixDatagram,
    own: PathBuf,
}

impl Drop for Ctrl {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.own);
    }
}

impl Ctrl {
    pub fn open(path: &Path) -> io::Result<Ctrl> {
        // wpa_supplicant answers to the sender's address, so this end needs a name of its own
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let own = std::env::temp_dir().join(format!("oos-wlan-{}-{}.sock", std::process::id(), n));
        let _ = std::fs::remove_file(&own);
        let sock = UnixDatagram::bind(&own)?;
        let c = Ctrl { sock, own };
        c.sock.connect(path)?;
        c.sock.set_read_timeout(Some(Duration::from_secs(5)))?;
        c.sock.set_write_timeout(Some(Duration::from_secs(5)))?;
        Ok(c)
    }

    /// A connection that receives wpa_supplicant's events (`event`); not for commands.
    pub fn attach(path: &Path) -> io::Result<Ctrl> {
        let c = Ctrl::open(path)?;
        match c.ask("ATTACH")?.trim() {
            "OK" => Ok(c),
            a => Err(io::Error::other(format!("ATTACH: {}", a))),
        }
    }

    /// The next event of an attached connection, without its `<level>` prefix; None once `until` has passed.
    pub fn event(&self, until: Instant) -> Option<String> {
        let left = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
        self.sock.set_read_timeout(Some(left)).ok()?;
        // a certificate event carries the certificate in hex: a few kB
        let mut b = vec![0u8; 64 * 1024];
        let n = self.sock.recv(&mut b).ok()?;
        let s = String::from_utf8_lossy(&b[..n]).into_owned();
        Some(match s.strip_prefix('<').and_then(|r| r.split_once('>')) {
            Some((_, rest)) => rest.to_string(),
            None => s,
        })
    }

    /// A command whose answer comes back as an event of this connection (`Monitor`'s ATTACH).
    pub(super) fn send_only(&self, cmd: &str) -> io::Result<()> {
        self.sock.send(cmd.as_bytes()).map(|_| ())
    }

    /// One command and its answer.
    pub fn ask(&self, cmd: &str) -> io::Result<String> {
        self.sock.send(cmd.as_bytes())?;
        let mut b = vec![0u8; 16 * 1024];
        let n = self.sock.recv(&mut b)?;
        Ok(String::from_utf8_lossy(&b[..n]).into_owned())
    }

    /// A command that answers OK.
    fn ok(&self, cmd: &str) -> Result<(), String> {
        let word = cmd.split(' ').next().unwrap_or(cmd);
        match self.ask(cmd) {
            Ok(a) if a.trim() == "OK" => Ok(()),
            Ok(a) => Err(format!("{}: {}", word, a.trim())),
            Err(e) => Err(format!("{}: {}", word, e)),
        }
    }

    pub fn status(&self) -> io::Result<Status> {
        self.ask("STATUS").map(|t| parse_status(&t))
    }

    pub fn signal(&self) -> Option<i32> {
        parse_signal(&self.ask("SIGNAL_POLL").ok()?)
    }

    /// Starts a scan (a running one is as good as a new one).
    pub fn scan(&self) -> Result<(), String> {
        match self.ask("SCAN") {
            Ok(a) if matches!(a.trim(), "OK" | "FAIL-BUSY") => Ok(()),
            Ok(a) => Err(format!("SCAN: {}", a.trim())),
            Err(e) => Err(format!("SCAN: {}", e)),
        }
    }

    /// Every network of wpa_supplicant's BSS table, one BSS at a time: SCAN_RESULTS stops at 4096 bytes, about
    /// 45 lines. The strongest access point of each name, strongest first, as `parse_scan`.
    pub fn bss_list(&self) -> io::Result<Vec<Net>> {
        const MASK: &str = "MASK=0x1885";
        let mut lines = String::from("bssid / frequency / signal level / flags / ssid\n");
        let mut cmd = format!("BSS FIRST {}", MASK);
        let mut seen = std::collections::HashSet::new();
        for count in 0..=BSS_MAX {
            let a = self.ask(&cmd)?;
            let field = |k: &str| a.lines().find_map(|l| l.strip_prefix(k).map(str::to_string));
            let Some(id) = field("id=") else { return Ok(parse_scan(&lines)) };
            if count == BSS_MAX {
                return Err(io::Error::other("BSS table exceeds the scan limit"));
            }
            let id: u32 = id.parse().map_err(|_| io::Error::other("Invalid BSS identifier"))?;
            if !seen.insert(id) {
                return Err(io::Error::other("BSS table repeated an identifier"));
            }
            lines.push_str(&format!(
                "-\t{}\t{}\t{}\t{}\n",
                field("freq=").unwrap_or_default(),
                field("level=").unwrap_or_default(),
                field("flags=").unwrap_or_default(),
                field("ssid=").unwrap_or_default()
            ));
            cmd = format!("BSS NEXT-{} {}", id, MASK);
        }
        Err(io::Error::other("BSS table exceeds the scan limit"))
    }

    pub fn networks(&self) -> io::Result<Vec<Saved>> {
        // The saved networks, page by page (`REPLY`).
        self.networks_in(REPLY)
    }

    fn networks_in(&self, reply: usize) -> io::Result<Vec<Saved>> {
        let mut all: Vec<Saved> = Vec::new();
        for _ in 0..PAGES {
            let last = all.last().map(|n| n.id);
            let t = self.ask(&last.map_or("LIST_NETWORKS".into(), |id| format!("LIST_NETWORKS LAST_ID={}", id)))?;
            if t.lines().next() != Some("network id / ssid / bssid / flags") {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid LIST_NETWORKS header"));
            }
            if !t.ends_with('\n')
                || t.lines().skip(1).any(|line| {
                    let fields: Vec<_> = line.split('\t').collect();
                    fields.len() != 4 || fields[0].parse::<u32>().is_err()
                })
            {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid LIST_NETWORKS row"));
            }
            let page = parse_networks(&t);
            // the ids only rise: a page that goes back is a repeat
            if page.is_empty() || last.is_some_and(|l| page[0].id <= l) {
                break;
            }
            all.extend(page);
            if t.len() + LINE_MAX <= reply {
                break;
            }
        }
        Ok(all)
    }

    /// A new network, not saved yet and not selected. Also found hidden.
    pub fn add(&self, ssid: &[u8], key: Key) -> Result<u32, String> {
        let a = self.ask("ADD_NETWORK").map_err(|e| e.to_string())?;
        let id: u32 = a.trim().parse().map_err(|_| format!("ADD_NETWORK: {}", a.trim()))?;
        let set = || -> Result<(), String> {
            self.ok(&format!("SET_NETWORK {} ssid {}", id, hex(ssid)))?;
            self.ok(&format!("SET_NETWORK {} scan_ssid 1", id))?;
            match key {
                Key::Psk(k) => self.ok(&format!("SET_NETWORK {} psk {}", id, hex(k))),
                Key::Open => self.ok(&format!("SET_NETWORK {} key_mgmt NONE", id)),
                Key::Sae(pass) => {
                    // both ways to the password element: hash-to-element where the access point offers it (always
                    // on 6 GHz), else hunting and pecking. A setting of the whole file, saved with it.
                    self.ok("SET sae_pwe 2")?;
                    self.ok(&format!("SET_NETWORK {} key_mgmt SAE SAE-EXT-KEY", id))?;
                    self.ok(&format!("SET_NETWORK {} ieee80211w 2", id))?;
                    self.ok(&format!("SET_NETWORK {} sae_password {}", id, hex(pass.as_bytes())))
                }
            }
        };
        if let Err(e) = set() {
            // a network without its key would stay out of the saved file and stop every later save (`whole`)
            return Err(match self.remove(id) {
                Ok(()) => e,
                Err(r) => format!("{}; network {} stays until the next start: {}", e, id, r),
            });
        }
        Ok(id)
    }

    /// Joins this network now (the others are left alone until `enable_all`).
    pub fn select(&self, id: u32) -> Result<(), String> {
        self.ok(&format!("SELECT_NETWORK {}", id))
    }

    /// After a selection: every saved network may be joined again, this one stays if it is connected.
    pub fn enable_all(&self) -> Result<(), String> {
        self.ok("ENABLE_NETWORK all")
    }

    pub fn remove(&self, id: u32) -> Result<(), String> {
        self.ok(&format!("REMOVE_NETWORK {}", id))
    }

    /// Saves the networks for the next boot: SAVE_CONFIG writes the RAM file, then it replaces the saved one (`publish`).
    pub fn save(&self) -> Result<(), String> {
        self.save_to(Path::new(RAM_CONF), Path::new(DATA))
    }

    fn save_to(&self, ram: &Path, data: &Path) -> Result<(), String> {
        self.ok("SAVE_CONFIG")?;
        let n = self.networks().map_err(|e| format!("LIST_NETWORKS: {}", e))?.len();
        publish(ram, data, n).map_err(|e| format!("Saving the networks: {}", e))
    }
}

/// Puts the RAM file on the data partition when it is mounted (`setups` there, as `/bin/oos-wlan` checks): written in
/// one step (`fsutil::write_atomic`), so a cut leaves the old file or the new one. A RAM file that is not `whole` is
/// refused and the saved one stays: wpa_supplicant answers OK to SAVE_CONFIG even when its write stopped half-way.
fn publish(ram: &Path, data: &Path, networks: usize) -> io::Result<()> {
    publish_with_sync(ram, data, networks, fsutil::sync_dir)
}

fn publish_with_sync(
    ram: &Path,
    data: &Path,
    networks: usize,
    sync: impl Fn(&Path) -> io::Result<()>,
) -> io::Result<()> {
    if !data.join("setups").is_dir() {
        return Ok(());
    }
    let bytes = std::fs::read(ram)?;
    whole(&bytes, networks)
        .map_err(|why| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {}", ram.display(), why)))?;
    let path = data.join(SAVED_CONF);
    let dir = path.parent().unwrap_or(data);
    match std::fs::create_dir(dir) {
        Ok(()) => fsutil::sync_dir(dir)?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    fsutil::write_atomic(&path, &bytes, &Opts { mode: Some(0o600), dir_sync: DirSync::Skip, ..Default::default() })?;
    sync(&path).map_err(|e| io::Error::other(format!("Saved list replaced; durability not confirmed: {}", e)))
}

/// Whether a file of wpa_supplicant is whole: the line OOS starts it with, a block for each of the `networks` it
/// lists, the last one closed. 2.11 leaves out WPS, temporary and read-only networks and PSK networks without a key
/// (`wpa_config_write`); OOS adds none of them, so a count that differs is named rather than published.
fn whole(conf: &[u8], networks: usize) -> Result<(), String> {
    let lines = || conf.split(|&b| b == b'\n');
    if !conf.ends_with(b"\n") || !lines().any(|l| l == b"update_config=1") {
        return Err("cut short".into());
    }
    let blocks = lines().filter(|l| *l == b"network={").count();
    if blocks != networks {
        return Err(format!("{} of the {} networks wpa_supplicant lists", blocks, networks));
    }
    if networks > 0 && !conf.ends_with(b"\n}\n") {
        return Err("cut short".into());
    }
    if let Some(n) = lines().position(cut_on_reading) {
        return Err(format!("line {} would not read back", n + 1));
    }
    Ok(())
}

/// Whether wpa_supplicant 2.11 would cut this line when it reads the file (`wpa_config_get_line`): at the first `#`
/// outside a pair of quotes. It writes no comments, so a cut is a value that would read back short or not at all, as
/// a quoted value with a `"` and a `#` in it would. rootfs/build-wlan-tools.sh makes it write such a value in hex.
fn cut_on_reading(line: &[u8]) -> bool {
    let s = line.trim_ascii_start();
    if s.first() == Some(&b'#') {
        return false;
    }
    let find = |from: usize, c: u8| s.get(from..)?.iter().position(|&b| b == c).map(|i| from + i);
    // the same steps as the C: skip each pair of quotes that opens before the `#`
    let (mut end, mut from) = (find(0, b'#'), 0);
    while let Some(e) = end {
        let Some(open) = find(from, b'"').filter(|&o| o < e) else { break };
        let Some(close) = find(open + 1, b'"') else { break };
        from = close + 1;
        if from > e {
            end = find(from, b'#');
        }
    }
    end.is_some()
}

#[cfg(test)]
mod tests {
    #[test]
    fn simultaneous_control_connections_keep_their_own_replies() {
        let path = std::env::temp_dir().join(format!("oos-two-{}.sock", std::process::id()));
        let server = UnixDatagram::bind(&path).unwrap();
        let first = Ctrl::open(&path).unwrap();
        let second = Ctrl::open(&path).unwrap();
        let peer = std::thread::spawn(move || {
            let mut b = [0; 16];
            for _ in 0..2 {
                let (n, from) = server.recv_from(&mut b).unwrap();
                assert_eq!(&b[..n], b"PING");
                server.send_to(b"PONG", from.as_pathname().unwrap()).unwrap();
            }
        });
        assert_eq!(first.ask("PING").unwrap(), "PONG");
        assert_eq!(second.ask("PING").unwrap(), "PONG");
        peer.join().unwrap();
        drop((first, second));
        std::fs::remove_file(path).unwrap();
    }

    use super::*;

    /// IEEE 802.11i H.4.3 test vectors.
    #[test]
    fn key_of_a_passphrase() {
        assert_eq!(hex(&psk("password", b"IEEE")), "f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e");
        assert_eq!(
            hex(&psk("ThisIsAPassword", b"ThisIsASSID")),
            "0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af"
        );
        // longest password, longest name (the value comes from Python's hashlib)
        assert_eq!(
            hex(&psk(&format!("{}xyz", "a\"#b c".repeat(10)), &[b'Z'; 32])),
            "986b0d59e31ee983f3ddda05e5382ace06ff85570d0294cd10df55f38f7773f4"
        );
    }

    #[test]
    fn scan_list() {
        let t = "bssid / frequency / signal level / flags / ssid\n\
                 aa:bb:cc:00:00:01\t2412\t-71\t[WPA2-PSK-CCMP][ESS]\tLabor\n\
                 aa:bb:cc:00:00:02\t2437\t-48\t[WPA2-PSK-CCMP][WPS][ESS]\tLabor\n\
                 aa:bb:cc:00:00:03\t2462\t-60\t[ESS]\tGast\\x20Netz\n\
                 aa:bb:cc:00:00:04\t2462\t-30\t[WPA2-EAP-CCMP][ESS]\tFirma\n\
                 aa:bb:cc:00:00:05\t2462\t-20\t[WPA2-PSK-CCMP][ESS]\t\n\
                 aa:bb:cc:00:00:06\t2412\t-80\t[RSN-SAE-CCMP][ESS]\tNeu\n\
                 kaputt\n";
        let v = parse_scan(t);
        assert_eq!(v.iter().map(Net::name).collect::<Vec<_>>(), ["Firma", "Labor", "Gast Netz", "Neu"]);
        assert_eq!((v[1].signal, v[1].freq, v[1].security), (-48, 2437, Security::Psk));
        assert_eq!(v[0].security, Security::Other("enterprise"));
        assert_eq!(v[2].security, Security::Open);
        assert_eq!(v[3].security, Security::Sae);
    }

    /// The reader's rule (wpa_config_get_line): `#` ends a line outside a pair of quotes only.
    #[test]
    fn lines_the_reader_would_cut() {
        for line in ["\tsae_password=\"se\"cr#t p\\ss\"", "\tssid=\"a\"#b\"", "\tpsk=ab # note"] {
            assert!(cut_on_reading(line.as_bytes()), "{}", line);
        }
        for line in [
            "\tsae_password=\"ab#cd\"",
            "\tsae_password=\"ab\"cd\"",
            "\tsae_password=7365226372237420705c7373",
            "# a comment",
            "\tssid=\"Gast\"",
        ] {
            assert!(!cut_on_reading(line.as_bytes()), "{}", line);
        }
    }

    #[test]
    fn mixed_wpa2_wpa3_counts_as_psk() {
        assert_eq!(Security::of("[WPA2-PSK+SAE-CCMP][ESS]"), Security::Psk);
        assert_eq!(Security::of("[WPA2-PSK-CCMP][RSN-PSK+SAE-CCMP][ESS]"), Security::Psk);
    }

    /// The flags wpa_supplicant 2.11 shows for a network that takes only SAE (`wpa_supplicant_ie_txt`).
    #[test]
    fn wpa3_only_is_sae() {
        for flags in [
            "[WPA2-SAE-CCMP][ESS]",
            "[WPA2-SAE+SAE-EXT-KEY-CCMP][ESS]",
            "[WPA2-SAE-EXT-KEY-GCMP-256][ESS]",
            "[WPA2-FT/SAE+SAE-CCMP][WPS][ESS]",
        ] {
            assert_eq!(Security::of(flags), Security::Sae, "{}", flags);
        }
        assert_eq!(Security::of("[WPA2-FT/SAE-CCMP][ESS]"), Security::Other("WPA3 FT"));
        assert_eq!(Security::of("[WPA2-EAP-CCMP][ESS]"), Security::Other("enterprise"));
        assert_eq!(Security::of("[WPA2-OWE-CCMP][ESS]"), Security::Other("OWE"));
    }

    #[test]
    fn ssid_escapes() {
        assert_eq!(unescape(r#"a\\b\"c\n\t\e\x41\xc3\xa4"#), b"a\\b\"c\n\t\x1bA\xc3\xa4");
        // cut off by a broken peer: no panic, nothing invented
        assert_eq!(unescape("a\\"), b"a\\");
        assert_eq!(unescape(r"\xg"), b"xg");
        assert_eq!(unescape(r"\xC3\xa4\x4g\x\x4"), b"\xc3\xa4\x04gx\x04");
        assert_eq!(name(b"a\xff\n"), "a\u{fffd}?");
    }

    #[test]
    fn saved_list() {
        let t = "network id / ssid / bssid / flags\n0\tLabor\tany\t[CURRENT]\n1\tGast\tany\t[DISABLED]\n2\tX\tany\t[TEMP-DISABLED]\nnix\n";
        let v = parse_networks(t);
        assert_eq!(v.len(), 3);
        assert!(!v[0].disabled && v[1].disabled && v[2].temp_disabled && !v[2].disabled);
        assert_eq!(v[1].ssid, b"Gast");
    }

    #[test]
    fn status_and_signal() {
        let s = parse_status("bssid=aa:bb\nfreq=2437\nssid=Labor\nid=0\nmode=station\nwpa_state=COMPLETED\nip_address=192.168.1.5\naddress=00:11:22:33:44:55\n");
        assert!(s.connected());
        assert_eq!((s.ssid.as_slice(), s.ip.as_str(), s.freq), (&b"Labor"[..], "192.168.1.5", 2437));
        assert!(!parse_status("wpa_state=SCANNING\n").connected());
        // nothing trimmed (an SSID may start or end with a blank), the last of a repeated key, `#` in a value
        assert_eq!(parse_status("ssid=a\n ssid=b\nssid =c\n#ssid=d\nssid= e#f \n").ssid, b" e#f ");
        assert_eq!(parse_signal("RSSI=-54\nLINKSPEED=65\n"), Some(-54));
        assert_eq!(parse_signal("FAIL\n"), None);
    }

    #[test]
    fn passwords() {
        assert!(pass_problem("1234567").is_some());
        assert!(pass_problem("12345678").is_none());
        assert!(pass_problem(&"x".repeat(63)).is_none());
        assert!(pass_problem(&"x".repeat(64)).is_some());
        assert!(pass_problem("passwörter").is_some());
    }

    /// A file as wpa_supplicant 2.11 writes it, with two networks.
    const CONF: &[u8] = b"ctrl_interface=/run/wpa_supplicant\nupdate_config=1\n\nnetwork={\n\tssid=4c61626f72\n\
        \tpsk=abab\n\tscan_ssid=1\n}\n\nnetwork={\n\tssid=47617374\n\tkey_mgmt=NONE\n\tscan_ssid=1\n}\n";

    // Break it catches: a file that wpa_supplicant cut short (it answers OK all the same) put on the card in place of
    // the whole one
    #[test]
    fn only_a_whole_file_is_whole() {
        assert_eq!(whole(CONF, 2), Ok(()));
        assert_eq!(whole(b"ctrl_interface=/run/wpa_supplicant\nupdate_config=1\n", 0), Ok(()));
        assert!((0..CONF.len()).all(|n| whole(&CONF[..n], 2).is_err()), "a cut file passed");
        assert_eq!(whole(CONF, 3).unwrap_err(), "2 of the 3 networks wpa_supplicant lists");
        assert_eq!(whole(CONF, 1).unwrap_err(), "2 of the 1 networks wpa_supplicant lists");
        assert_eq!(whole(b"", 0).unwrap_err(), "cut short");
        assert_eq!(whole(b"update_config=1", 0).unwrap_err(), "cut short");
        assert!(whole(b"network={\n}\n", 1).is_err());
        assert!(whole(&[0xff; 64], 0).is_err());
    }

    /// A fake wpa_supplicant that expects `script` (command, answer) in this order, then stops.
    fn fake(p: &Path, script: &'static [(&'static str, &'static str)]) -> std::thread::JoinHandle<()> {
        let srv = UnixDatagram::bind(p).unwrap();
        std::thread::spawn(move || {
            let mut b = [0u8; 512];
            for (cmd, answer) in script {
                let (n, from) = srv.recv_from(&mut b).unwrap();
                assert_eq!(&String::from_utf8_lossy(&b[..n]), cmd);
                srv.send_to(answer.as_bytes(), from.as_pathname().unwrap()).unwrap();
            }
        })
    }

    // Break it catches: a failed SAVE_CONFIG or a cut-short RAM file replacing the saved networks; the saved file
    // readable by others; a staging file left by a cut during the last save stopping the next one; a save that
    // writes the card although no data partition is mounted
    #[test]
    fn a_save_replaces_the_saved_file_only_with_a_whole_one() {
        use std::os::unix::fs::PermissionsExt;
        const LIST: &str = "network id / ssid / bssid / flags\n0\tLabor\tany\t[CURRENT]\n1\tGast\tany\t\n";
        let dir = std::env::temp_dir().join(format!("oos-wlan-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("oos");
        std::fs::create_dir_all(&data).unwrap();
        let ram = dir.join("ram.conf");
        let saved = data.join(SAVED_CONF);
        let save = |name: &str, script: &'static [(&'static str, &'static str)]| {
            let p = dir.join(name);
            let t = fake(&p, script);
            let r = Ctrl::open(&p).unwrap().save_to(&ram, &data);
            t.join().unwrap();
            r
        };
        let ok: &[(&str, &str)] = &[("SAVE_CONFIG", "OK\n"), ("LIST_NETWORKS", LIST)];

        std::fs::write(&ram, CONF).unwrap();
        save("nodata", ok).unwrap();
        assert!(!saved.parent().unwrap().exists(), "written without a data partition");

        std::fs::create_dir(data.join("setups")).unwrap();
        save("first", ok).unwrap();
        assert_eq!(std::fs::read(&saved).unwrap(), CONF);
        assert_eq!(std::fs::metadata(&saved).unwrap().permissions().mode() & 0o777, 0o600);

        std::fs::write(&ram, b"ctrl_interface=/run/wpa_supplicant\nupdate_config=1\n").unwrap();
        assert_eq!(save("fail", &[("SAVE_CONFIG", "FAIL\n")]).unwrap_err(), "SAVE_CONFIG: FAIL");
        std::fs::write(&ram, &CONF[..CONF.len() - 20]).unwrap();
        assert!(save("short", ok).unwrap_err().ends_with("ram.conf: cut short"));
        // a quoted value that the reader would cut at its `#`: the saved list stays
        let cut = String::from_utf8_lossy(CONF).replacen("ssid=", "sae_password=\"se\"cr#t p\\ss\"\n\tssid=", 1);
        std::fs::write(&ram, &cut).unwrap();
        assert!(save("cut", ok).unwrap_err().ends_with("would not read back"), "{}", cut);
        assert_eq!(std::fs::read(&saved).unwrap(), CONF);
        assert_eq!(std::fs::read(&saved).unwrap(), CONF, "the saved networks were replaced");

        // Forgetting the last entry must not publish an empty RAM file after a failed list request.
        std::fs::write(&ram, b"update_config=1\n").unwrap();
        for (name, reply) in [("list-fail", "FAIL\n"), ("list-malformed", "garbage\n")] {
            let script = Box::leak(vec![("SAVE_CONFIG", "OK\n"), ("LIST_NETWORKS", reply)].into_boxed_slice());
            assert!(save(name, script).unwrap_err().contains("Invalid LIST_NETWORKS header"));
            assert_eq!(std::fs::read(&saved).unwrap(), CONF);
        }

        // A valid header cannot make malformed rows a confirmed empty list after forgetting the last network.
        for (i, row) in ["not-a-row\n", "0\tLabor\n", "bad\tLabor\tany\t\n", "0\tLabor\tany\t", "\n"].iter().enumerate()
        {
            let reply = Box::leak(format!("network id / ssid / bssid / flags\n{}", row).into_boxed_str());
            let script = Box::leak(vec![("SAVE_CONFIG", "OK\n"), ("LIST_NETWORKS", &*reply)].into_boxed_slice());
            assert!(save(&format!("bad-row-{}", i), script).unwrap_err().contains("Invalid LIST_NETWORKS row"));
            assert_eq!(std::fs::read(&saved).unwrap(), CONF);
        }
        save("empty", &[("SAVE_CONFIG", "OK\n"), ("LIST_NETWORKS", "network id / ssid / bssid / flags\n")]).unwrap();
        assert_eq!(std::fs::read(&saved).unwrap(), b"update_config=1\n");

        // a cut during the last save left part of the staging file; the saved one is the old, whole file
        std::fs::write(saved.with_extension("conf.new"), &CONF[..10]).unwrap();
        let one = b"ctrl_interface=/run/wpa_supplicant\nupdate_config=1\n\nnetwork={\n\tssid=4c61626f72\n}\n";
        std::fs::write(&ram, one).unwrap();
        save(
            "after-cut",
            &[("SAVE_CONFIG", "OK\n"), ("LIST_NETWORKS", "network id / ssid / bssid / flags\n0\tLabor\tany\t\n")],
        )
        .unwrap();
        assert_eq!(std::fs::read(&saved).unwrap(), one);
        assert!(!saved.with_extension("conf.new").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Break it catches: a list cut by wpa_supplicant's answer size taken as the whole list (every save would then
    // stop at `whole`), a peer that repeats a page keeping the caller in a loop
    #[test]
    fn a_full_answer_is_followed_by_the_next_page() {
        // a smaller answer size than wpa_supplicant's: macOS sends no datagram over 2048 bytes by default
        const R: usize = 1024;
        fn page(ids: std::ops::Range<u32>) -> &'static str {
            let mut t = String::from("network id / ssid / bssid / flags\n");
            ids.for_each(|i| t += &format!("{}\t{}\tany\t[DISABLED]\n", i, "\\x41".repeat(8)));
            Box::leak(t.into_boxed_str())
        }
        let full = page(0..16);
        assert!(full.len() + LINE_MAX > R && full.len() <= R, "{}", full.len());
        let dir = std::env::temp_dir().join(format!("oos-wlan-pages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let list = |name: &str, script: Vec<(&'static str, &'static str)>| {
            let p = dir.join(name);
            let t = fake(&p, Box::leak(script.into_boxed_slice()));
            let v = Ctrl::open(&p).unwrap().networks_in(R).unwrap();
            t.join().unwrap();
            v.iter().map(|n| n.id).collect::<Vec<_>>()
        };
        let next = "LIST_NETWORKS LAST_ID=15";
        assert_eq!(list("pages", vec![("LIST_NETWORKS", full), (next, page(16..18))]), (0..18).collect::<Vec<_>>());
        assert_eq!(list("repeat", vec![("LIST_NETWORKS", full), (next, full)]), (0..16).collect::<Vec<_>>());
        assert_eq!(list("short", vec![("LIST_NETWORKS", page(0..2))]), [0, 1]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_sync_failure_reports_the_replaced_file() {
        let dir = std::env::temp_dir().join(format!("oos-wlan-durability-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("setups")).unwrap();
        std::fs::create_dir_all(dir.join("wlan")).unwrap();
        let ram = dir.join("ram.conf");
        let saved = dir.join(SAVED_CONF);
        std::fs::write(&saved, CONF).unwrap();
        std::fs::write(&ram, b"update_config=1\n").unwrap();
        let error = publish_with_sync(&ram, &dir, 0, |_| Err(io::Error::other("injected sync failure"))).unwrap_err();
        assert_eq!(error.to_string(), "Saved list replaced; durability not confirmed: injected sync failure");
        assert_eq!(std::fs::read(&saved).unwrap(), b"update_config=1\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A fake wpa_supplicant on a socket: the commands of `add`, a select and `enable_all`.
    fn commands(name: &str, key: Key) -> Vec<String> {
        let dir = std::env::temp_dir().join(format!("oos-wlan-test-{}-{}", name, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("wlan0");
        let srv = UnixDatagram::bind(&p).unwrap();
        let t = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut b = [0u8; 512];
            loop {
                let (n, from) = srv.recv_from(&mut b).unwrap();
                let c = String::from_utf8_lossy(&b[..n]).into_owned();
                let a = if c == "ADD_NETWORK" { "3\n" } else { "OK\n" };
                srv.send_to(a.as_bytes(), from.as_pathname().unwrap()).unwrap();
                let end = c == "ENABLE_NETWORK all";
                seen.push(c);
                if end {
                    return seen;
                }
            }
        });
        let c = Ctrl::open(&p).unwrap();
        let id = c.add(b"a b\"\n", key).unwrap();
        c.select(id).unwrap();
        c.enable_all().unwrap();
        let seen = t.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        seen
    }

    /// The commands a join sends, with only hex in them.
    #[test]
    fn join_commands() {
        let seen = commands("psk", Key::Psk(&[0xab; 32]));
        assert_eq!(seen[1], "SET_NETWORK 3 ssid 612062220a");
        assert_eq!(seen[3], format!("SET_NETWORK 3 psk {}", "ab".repeat(32)));
        assert!(!seen.iter().any(|c| c.contains("key_mgmt") || c.contains("ieee80211w")), "{:?}", seen);
        assert_eq!(commands("open", Key::Open)[3], "SET_NETWORK 3 key_mgmt NONE");
    }

    /// WPA3 only: SAE with management frame protection required, both PWE methods, the password in hex.
    #[test]
    fn sae_join_commands() {
        let seen = commands("sae", Key::Sae("se\"cr#t p\\ss"));
        assert_eq!(
            seen,
            [
                "ADD_NETWORK",
                "SET_NETWORK 3 ssid 612062220a",
                "SET_NETWORK 3 scan_ssid 1",
                "SET sae_pwe 2",
                "SET_NETWORK 3 key_mgmt SAE SAE-EXT-KEY",
                "SET_NETWORK 3 ieee80211w 2",
                "SET_NETWORK 3 sae_password 7365226372237420705c7373",
                "SELECT_NETWORK 3",
                "ENABLE_NETWORK all",
            ]
        );
    }
}

#[cfg(test)]
#[path = "wlan/bss_tests.rs"]
mod bss_tests;
