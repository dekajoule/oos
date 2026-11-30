// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! WLAN through a USB stick (docs/wlan.md): the client side of wpa_supplicant's control socket and the parsers
//! of its answers. `/bin/oos-wlan` loads the driver and runs wpa_supplicant and DHCP; this module asks it for networks
//! and tells it which one to join. The configuration is wpa_supplicant's own file, written by its SAVE_CONFIG.
//!
//! Only the hexadecimal forms reach wpa_supplicant (SSID bytes, the 256-bit key derived here), so no name or password
//! can break out of a command or of the saved file, and the password itself is never stored.

mod monitor;
pub use monitor::Monitor;

use crate::update::hash::{sha1, unhex};
use std::io;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The interface the stick's driver creates.
pub const IFACE: &str = "wlan0";
/// wpa_supplicant's control socket of `IFACE`.
pub const CTRL: &str = "/run/wpa_supplicant/wlan0";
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
    /// not supported here: WPA3 only, enterprise, WEP
    Other(&'static str),
}

impl Security {
    pub fn of(flags: &str) -> Security {
        if flags.contains("PSK") {
            Security::Psk
        } else if flags.contains("SAE") {
            Security::Other("WPA3")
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

    /// A command whose answer comes back as an event of this connection (`Monitor`'s PING).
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

    /// Every network of wpa_supplicant's BSS table, one BSS at a time: SCAN_RESULTS stops at 4096 bytes, a few dozen
    /// access points. The strongest access point of each name, strongest first, as `parse_scan`.
    pub fn bss_list(&self) -> io::Result<Vec<Net>> {
        const MASK: &str = "MASK=0x1885";
        let mut lines = String::from("bssid / frequency / signal level / flags / ssid\n");
        let mut cmd = format!("BSS FIRST {}", MASK);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..BSS_MAX {
            let a = self.ask(&cmd)?;
            let field = |k: &str| a.lines().find_map(|l| l.strip_prefix(k).map(str::to_string));
            let Some(id) = field("id=") else { return Ok(parse_scan(&lines)) };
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
        self.ask("LIST_NETWORKS").map(|t| parse_networks(&t))
    }

    /// A new network, not saved yet and not selected; `key` None = open. Also found hidden.
    pub fn add(&self, ssid: &[u8], key: Option<&[u8; 32]>) -> Result<u32, String> {
        let a = self.ask("ADD_NETWORK").map_err(|e| e.to_string())?;
        let id: u32 = a.trim().parse().map_err(|_| format!("ADD_NETWORK: {}", a.trim()))?;
        let set = || -> Result<(), String> {
            self.ok(&format!("SET_NETWORK {} ssid {}", id, hex(ssid)))?;
            self.ok(&format!("SET_NETWORK {} scan_ssid 1", id))?;
            match key {
                Some(k) => self.ok(&format!("SET_NETWORK {} psk {}", id, hex(k))),
                None => self.ok(&format!("SET_NETWORK {} key_mgmt NONE", id)),
            }
        };
        if let Err(e) = set() {
            let _ = self.remove(id);
            return Err(e);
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

    /// Writes the networks to wpa_supplicant's file.
    pub fn save(&self) -> Result<(), String> {
        self.ok("SAVE_CONFIG")
    }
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

    // Public main supports one control client per process. Keep independent socket fixtures from unlinking
    // each other's reply address; support for simultaneous clients is a separate fix.
    pub(super) static CONTROL: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
        assert_eq!(v[3].security, Security::Other("WPA3"));
    }

    #[test]
    fn mixed_wpa2_wpa3_counts_as_psk() {
        assert_eq!(Security::of("[WPA2-PSK+SAE-CCMP][ESS]"), Security::Psk);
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

    /// A fake wpa_supplicant on a socket: the commands a join sends, with only hex in them.
    #[test]
    fn join_commands() {
        let _control = CONTROL.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("oos-wlan-test-{}", std::process::id()));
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
                let end = c == "SAVE_CONFIG";
                seen.push(c);
                if end {
                    return seen;
                }
            }
        });
        let c = Ctrl::open(&p).unwrap();
        let id = c.add(b"a b\"\n", Some(&[0xab; 32])).unwrap();
        c.select(id).unwrap();
        c.save().unwrap();
        let seen = t.join().unwrap();
        assert_eq!(seen[1], "SET_NETWORK 3 ssid 612062220a");
        assert_eq!(seen[3], format!("SET_NETWORK 3 psk {}", "ab".repeat(32)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
#[path = "wlan/bss_tests.rs"]
mod bss_tests;
