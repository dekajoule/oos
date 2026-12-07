// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Settings of the scope itself, not of a measurement: `/oos/system.conf`, `key = value` lines. A saved or recalled
//! setup does not touch them. Unknown lines of a newer version or written by hand stay in the file.
//!
//! ```text
//! ntp = off                 # System > Date and time > Time from NTP
//! ntp.server = dhcp        # dhcp: the server of the DHCP lease (option 42), else pool.ntp.org
//! tz = CET-1CEST,M3.5.0,M10.5.0/3  # or dhcp: the zone of the DHCP lease (option 100), else tz.fallback
//! tz.fallback = UTC0        # with tz = dhcp, while no lease names a valid zone
//! eth.retry_10m = on        # System > Network > 10 Mbit retry
//! net.show_addr = off       # System > Network > Show address: the address in the LAN and WLAN boxes of the top bar
//! remote.web = on           # System > Network > Remote services (also remote.scpi, remote.vxi11, remote.ssh,
//!                           # remote.mdns; remote.telnet of an older version is read and dropped: no telnet, ADR 0054)
//! remote.hislip = off       # System > Network > Remote services > HiSLIP on the scope (off by default, ADR 0102)
//! usb.net = off            # System > Network > Remote services > USB network (docs/usb-device.md)
//! ssh.password = on         # System > Network > Remote services > SSH settings > Password login
//! net.name = dho924s-123456 # the scope's name on the network (host name, <name>.local); written at the first start
//! graphics = gpu            # System > Graphics (gpu or cpu)
//! backlight = 100            # Display > Backlight, percent (10..100)
//! net.allow = 192.168.1.0/24 # System > Network > Remote services > Allowed (netacl.rs; rcS reads it, docs/network.md 6)
//! ```

use crate::clock::Tz;
use std::path::{Path, PathBuf};

/// On OOS's own data partition.
pub const PATH: &str = "/oos/system.conf";
/// The defaults of an image built for one unit (boot/build-dev-image.sh `OOS_UNIT`, docs/network.md 6); rcS reads
/// it too (`oos-conf`).
pub const IMAGE_PATH: &str = "/etc/oos/system.conf";
/// Without the data partition: in RAM, lost at power-off.
pub const TMP_PATH: &str = "/tmp/oos-system.conf";
/// `ntp.server = dhcp`: the NTP server the DHCP lease names (option 42, RFC 2132), else `FALLBACK_SERVER`.
pub const DHCP: &str = "dhcp";
pub const DEFAULT_SERVER: &str = DHCP;
/// Asked with `ntp.server = dhcp` while no lease names a server.
pub const FALLBACK_SERVER: &str = "pool.ntp.org";
/// The servers of a lease, space separated, one file per interface (`udhcpc.script`): `<this><interface>`.
pub const DHCP_NTP_FILE: &str = "/tmp/oos-dhcp-ntp.";
/// The interfaces whose lease counts, in this order.
pub const DHCP_IFACES: [&str; 2] = ["eth0", "wlan0"];
pub const DEFAULT_TZ: &str = "UTC0";
/// The POSIX zone strings of a lease (DHCP option 100, RFC 4833; `udhcpc.script`): `<this><interface>`.
pub const DHCP_TZ_FILE: &str = "/tmp/oos-dhcp-tz.";
/// Longest server name taken.
pub const SERVER_MAX: usize = 63;

#[derive(Clone, Debug, PartialEq)]
pub struct SysConf {
    /// set the clock from an NTP server once a network link is up (off: OOS sends nothing to the outside)
    pub ntp: bool,
    pub ntp_server: String,
    /// POSIX time zone string (clock.rs), or `dhcp`: the lease's (`tz_of`)
    pub tz: String,
    /// with `tz = dhcp`: the zone while no lease names a valid one
    pub tz_fallback: String,
    /// a link that comes up at 10 Mbit/s gets one more autonegotiation (ethlink.rs)
    pub eth_retry_10m: bool,
    /// System > Network > Show address: the LAN and WLAN boxes show the address. Off by default: pictures and
    /// photos of the screen are passed on, and the address is the owner's to show (`net.show_addr`)
    pub show_addr: bool,
    /// the network services (System > Network > Remote services): web page with the update path (8080), SCPI (5555),
    /// VXI-11 (111 and its core port), SSH (22, `/bin/oos-ssh` reads it too; off by default, docs/network.md 7)
    pub remote_web: bool,
    pub remote_scpi: bool,
    pub remote_vxi11: bool,
    /// HiSLIP (4880) on the scope: off by default, not yet verified on hardware (ADR 0102); a computer always serves it
    pub remote_hislip: bool,
    pub remote_ssh: bool,
    /// SSH login with the generated password as well as with a trusted key (`/bin/oos-ssh`)
    pub ssh_password: bool,
    /// the rear USB port as a network link to one computer (`/bin/oos-gadget` reads it too; off by default; verified on
    /// the unit with a Mac and Windows 11, not yet with Linux, docs/usb-device.md)
    pub usb_net: bool,
    /// the mDNS responder (mdns.rs): `<net_name>.local` and the services for computers that browse
    pub remote_mdns: bool,
    /// the scope's name on the network (`mdns::name_ok`): host name, sent to DHCP, `<name>.local`. Empty: not set yet,
    /// then the one from model and serial number (`Ui::net_name`)
    pub net_name: String,
    /// System > Graphics: the picture put together on the GPU (`gpu.rs`), else on the CPU. The GPU by default: a
    /// third less load on the frame loop, the same picture (gpu/README.md); where it does not start, the CPU draws.
    pub gpu: bool,
    /// Display > Backlight, percent (ui/backlight.rs)
    pub backlight: u32,
    /// System > Features: what is left out of the menus and pages (ids of `ui::features::features()`, `features.off`), and
    /// the decoders left out (protocol keys, `decoders.off`); nothing is left out by default
    pub features_off: Vec<String>,
    pub decoders_off: Vec<String>,
    /// `net.allow` of the image defaults (`IMAGE_PATH`): in force while the settings file has no line of its own; never
    /// written to the settings file (`net_allow`)
    image_net_allow: Option<String>,
    /// lines this version does not know, and the `net.allow` line (kept as it was written, `set_net_allow`)
    extra: Vec<String>,
}

impl Default for SysConf {
    fn default() -> Self {
        SysConf {
            ntp: false,
            ntp_server: DEFAULT_SERVER.into(),
            tz: DEFAULT_TZ.into(),
            tz_fallback: DEFAULT_TZ.into(),
            eth_retry_10m: true,
            show_addr: false,
            remote_web: true,
            remote_scpi: true,
            remote_vxi11: true,
            remote_hislip: false,
            remote_ssh: false,
            ssh_password: true,
            usb_net: false,
            remote_mdns: true,
            net_name: String::new(),
            gpu: true,
            backlight: 100,
            features_off: Vec::new(),
            decoders_off: Vec::new(),
            image_net_allow: None,
            extra: Vec::new(),
        }
    }
}

/// A host name or an address: letters, digits, `.`, `-`, `:` (IPv6).
pub fn server_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= SERVER_MAX
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || b".-:".contains(&c))
        && !s.starts_with(['-', '.'])
}

/// Where the server asked (or the zone in use) came from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NtpOrigin {
    /// the setting names it
    Set,
    /// `dhcp`: the lease of this interface
    Dhcp(&'static str),
    /// `dhcp`, but no lease names a server: `FALLBACK_SERVER`
    NoDhcp,
}

/// The server to ask for the setting `ntp.server`: the setting itself, or with `dhcp` the first good server of the
/// lease on eth0, else on wlan0, else `FALLBACK_SERVER`. `lease` gives the text of an interface's file
/// (`DHCP_NTP_FILE`), None without one. Called at each request: a lease can change at any time.
pub fn ntp_server(setting: &str, lease: impl Fn(&str) -> Option<String>) -> (String, NtpOrigin) {
    if setting != DHCP {
        return (setting.to_string(), NtpOrigin::Set);
    }
    for i in DHCP_IFACES {
        if let Some(s) = lease(i).and_then(|t| t.split_whitespace().find(|s| server_ok(s)).map(str::to_string)) {
            return (s, NtpOrigin::Dhcp(i));
        }
    }
    (FALLBACK_SERVER.to_string(), NtpOrigin::NoDhcp)
}

/// The zone for the settings `tz` and `tz.fallback`: the setting itself, or with `dhcp` the first string of the lease on
/// eth0, else on wlan0, that is a valid POSIX zone (`Tz::parse`: the string comes from the network), else the fallback.
/// `lease` gives the text of an interface's file (`DHCP_TZ_FILE`), None without one.
pub fn tz_of(setting: &str, fallback: &str, lease: impl Fn(&str) -> Option<String>) -> (String, NtpOrigin) {
    if setting != DHCP {
        return (setting.to_string(), NtpOrigin::Set);
    }
    for i in DHCP_IFACES {
        if let Some(s) = lease(i).map(|t| t.trim().to_string()).filter(|s| Tz::parse(s).is_ok()) {
            return (s, NtpOrigin::Dhcp(i));
        }
    }
    (fallback.to_string(), NtpOrigin::NoDhcp)
}

fn on_off(v: &str) -> Option<bool> {
    match v {
        "on" | "true" | "1" => Some(true),
        "off" | "false" | "0" => Some(false),
        _ => None,
    }
}

fn word(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

impl SysConf {
    /// The settings of a file's text, and what was wrong in it (those keys keep their defaults, except
    /// `remote.hislip`, which is off then).
    pub fn parse(text: &str) -> (SysConf, Vec<String>) {
        SysConf::parse_over(SysConf::default(), text)
    }

    /// `parse` with the defaults of `base` instead of the built-in ones (the image defaults, `IMAGE_PATH`).
    pub fn parse_over(base: SysConf, text: &str) -> (SysConf, Vec<String>) {
        let mut c = base;
        let mut bad = Vec::new();
        for (_, line, kv) in oos_hal::key_value_lines(text, str::trim) {
            let Some((k, v)) = kv else {
                bad.push(format!("not key = value: {}", line));
                continue;
            };
            let (k, v) = (k.trim(), uncomment(v));
            let ok = match k {
                "ntp" => on_off(v).map(|b| c.ntp = b).is_some(),
                "ntp.server" if v.eq_ignore_ascii_case(DHCP) => {
                    c.ntp_server = DHCP.into();
                    true
                }
                "ntp.server" => server_ok(v).then(|| c.ntp_server = v.into()).is_some(),
                "tz" if v.eq_ignore_ascii_case(DHCP) => {
                    c.tz = DHCP.into();
                    true
                }
                "tz" => Tz::parse(v).is_ok().then(|| c.tz = v.into()).is_some(),
                "tz.fallback" => Tz::parse(v).is_ok().then(|| c.tz_fallback = v.into()).is_some(),
                "eth.retry_10m" => on_off(v).map(|b| c.eth_retry_10m = b).is_some(),
                "net.show_addr" => on_off(v).map(|b| c.show_addr = b).is_some(),
                "remote.web" => on_off(v).map(|b| c.remote_web = b).is_some(),
                "remote.scpi" => on_off(v).map(|b| c.remote_scpi = b).is_some(),
                "remote.vxi11" => on_off(v).map(|b| c.remote_vxi11 = b).is_some(),
                // any other word is off, also over an image default of on (ADR 0102); still reported as not taken
                "remote.hislip" => {
                    let b = on_off(v);
                    c.remote_hislip = b == Some(true);
                    b.is_some()
                }
                // the telnet shell of earlier versions (ADR 0054): taken with any value and dropped, so an older file
                // loads without a refused line and the key is not written again
                "remote.telnet" => true,
                // the switch between the draw paths of earlier versions (Batch is the only one, ADR 0059): taken with
                // any value and dropped like `remote.telnet`
                "acq.pipeline" => true,
                "remote.ssh" => on_off(v).map(|b| c.remote_ssh = b).is_some(),
                "ssh.password" => on_off(v).map(|b| c.ssh_password = b).is_some(),
                "remote.mdns" => on_off(v).map(|b| c.remote_mdns = b).is_some(),
                "usb.net" => on_off(v).map(|b| c.usb_net = b).is_some(),
                "net.name" => {
                    let n = v.to_ascii_lowercase();
                    crate::mdns::name_ok(&n).then(|| c.net_name = n).is_some()
                }
                "graphics" => match v {
                    "cpu" | "gpu" => {
                        c.gpu = v == "gpu";
                        true
                    }
                    _ => false,
                },
                "backlight" => {
                    v.parse::<u32>().ok().filter(|p| (10..=100).contains(p)).map(|p| c.backlight = p).is_some()
                }
                "features.off" => {
                    c.features_off = id_list(k, v, &mut bad);
                    true
                }
                "decoders.off" => {
                    c.decoders_off = id_list(k, v, &mut bad);
                    true
                }
                _ => {
                    c.extra.push(line.to_string());
                    true
                }
            };
            if !ok {
                bad.push(format!("{}: {:?} not taken", k, v));
            }
        }
        (c, bad)
    }

    pub fn text(&self) -> String {
        let mut s = String::from("# OOS system settings: key = value (oos-ui, System menu)\n");
        s.push_str(&format!("ntp = {}\n", word(self.ntp)));
        s.push_str(&format!("ntp.server = {}\n", self.ntp_server));
        s.push_str(&format!("tz = {}\n", self.tz));
        if self.tz_fallback != DEFAULT_TZ {
            s.push_str(&format!("tz.fallback = {}\n", self.tz_fallback));
        }
        s.push_str(&format!("eth.retry_10m = {}\n", word(self.eth_retry_10m)));
        s.push_str(&format!("net.show_addr = {}\n", word(self.show_addr)));
        s.push_str(&format!("remote.web = {}\n", word(self.remote_web)));
        s.push_str(&format!("remote.scpi = {}\n", word(self.remote_scpi)));
        s.push_str(&format!("remote.vxi11 = {}\n", word(self.remote_vxi11)));
        s.push_str(&format!("remote.hislip = {}\n", word(self.remote_hislip)));
        s.push_str(&format!("remote.ssh = {}\n", word(self.remote_ssh)));
        s.push_str(&format!("ssh.password = {}\n", word(self.ssh_password)));
        s.push_str(&format!("remote.mdns = {}\n", word(self.remote_mdns)));
        s.push_str(&format!("usb.net = {}\n", word(self.usb_net)));
        if !self.net_name.is_empty() {
            s.push_str(&format!("net.name = {}\n", self.net_name));
        }
        s.push_str(&format!("graphics = {}\n", if self.gpu { "gpu" } else { "cpu" }));
        s.push_str(&format!("backlight = {}\n", self.backlight));
        if !self.features_off.is_empty() {
            s.push_str(&format!("features.off = {}\n", self.features_off.join(" ")));
        }
        if !self.decoders_off.is_empty() {
            s.push_str(&format!("decoders.off = {}\n", self.decoders_off.join(" ")));
        }
        for l in &self.extra {
            s.push_str(l);
            s.push('\n');
        }
        s
    }

    /// The time zone without a lease: the setting, with `dhcp` the fallback (UTC if the string is not one).
    pub fn zone(&self) -> Tz {
        let s = if self.tz == DHCP { &self.tz_fallback } else { &self.tz };
        Tz::parse(s).unwrap_or_else(|_| Tz::utc())
    }

    /// The defaults of an image built for one unit: the known keys of `image` (`IMAGE_PATH`); its other lines
    /// (`net.allow`, `eth.mac`: rcS and `netacl` read them there) are not copied into the settings file.
    pub fn image_defaults(image: &str) -> (SysConf, Vec<String>) {
        let (mut c, bad) = SysConf::parse(image);
        c.extra.clear();
        c.image_net_allow = value(image, "net.allow").map(str::to_string);
        (c, bad)
    }

    /// `net.allow` as rcS and `netacl` read it: the settings file's line (the last one, also an empty one), else the
    /// image default, else empty (no list).
    pub fn net_allow(&self) -> String {
        let own = self.extra.iter().filter_map(|l| value(l, "net.allow")).next_back();
        own.or(self.image_net_allow.as_deref()).unwrap_or("").to_string()
    }

    /// Sets the settings file's `net.allow` line (a value `netacl::canonical` took); None removes it, so the image
    /// default applies again.
    pub fn set_net_allow(&mut self, v: Option<&str>) {
        self.extra.retain(|l| value(l, "net.allow").is_none());
        if let Some(v) = v {
            self.extra.push(format!("net.allow = {}", v));
        }
    }

    /// From a file over the image defaults (`IMAGE_PATH`, none on most images); a missing file gives the defaults.
    /// Problems go to the log.
    pub fn load(path: &Path) -> SysConf {
        let base = match std::fs::read_to_string(IMAGE_PATH) {
            Ok(t) => {
                let (c, bad) = SysConf::image_defaults(&t);
                for e in bad {
                    eprintln!("oos-ui: {}: {}", IMAGE_PATH, e);
                }
                c
            }
            Err(_) => SysConf::default(),
        };
        SysConf::load_over(base, path)
    }

    /// `load` with the given defaults.
    pub fn load_over(base: SysConf, path: &Path) -> SysConf {
        match std::fs::read(path) {
            Ok(b) => {
                let (c, bad) = SysConf::parse_over(base, &String::from_utf8_lossy(&b));
                for e in bad {
                    eprintln!("oos-ui: {}: {}", path.display(), e);
                }
                c
            }
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("oos-ui: {}: {}", path.display(), e);
                }
                base
            }
        }
    }

    /// Replaces the file in one step and syncs it: the scope is switched off at the mains.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        use oos_hal::fsutil::{write_atomic, DirSync, Opts};
        let tmp = path.with_extension("conf.new");
        // the rename reaches the disk with the directory
        write_atomic(
            path,
            self.text().as_bytes(),
            &Opts { tmp: Some(&tmp), dir_sync: DirSync::Required, ..Default::default() },
        )
    }
}

/// The text the opt-in keys (`acq.*`, `perf.*`, `trig.*`, ...; `flag`, `setting_of`) are looked up in: the image
/// defaults (`IMAGE_PATH`), then the settings file (`default_path`). `value` takes the last line of a key, so the
/// settings file wins, also with an empty value, as `oos-conf` has it for the scripts.
pub fn fork_text() -> String {
    fork_text_of(
        &std::fs::read_to_string(default_path()).unwrap_or_default(),
        &std::fs::read_to_string(IMAGE_PATH).unwrap_or_default(),
    )
}

/// `fork_text` from the two files' text.
pub fn fork_text_of(settings: &str, image: &str) -> String {
    format!("{}\n{}", image, settings)
}

/// The ids of a list (`features.off`, `decoders.off`). A word that starts with `#` is no id, and written out after
/// its space it would start a comment: it is left out and named in `bad`, the other words stand, so a file with one
/// still loads.
fn id_list(k: &str, v: &str, bad: &mut Vec<String>) -> Vec<String> {
    let (ids, hash): (Vec<&str>, Vec<&str>) = v.split_whitespace().partition(|w| !w.starts_with('#'));
    if !hash.is_empty() {
        bad.push(format!("{}: {:?} left out, no id starts with '#'", k, hash.join(" ")));
    }
    ids.into_iter().map(str::to_string).collect()
}

/// The end of a value: a comment starts with `#` after a space or a tab.
fn uncomment(v: &str) -> &str {
    v.split(" #").next().unwrap_or("").split("\t#").next().unwrap_or("").trim()
}

/// The value of `key` in the text of a `key = value` file, by the one rule of system.conf (`SysConf::parse`, `oos-conf`
/// for the scripts): a line that starts with `#` is a comment, so is the rest of a line from a `#` after a space or a
/// tab, and of several lines of one key the last wins.
pub fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    oos_hal::key_value_lines(text, str::trim)
        .filter_map(|(_, _, kv)| kv.filter(|(k, _)| k.trim() == key).map(|(_, v)| uncomment(v)))
        .last()
}

/// `env` if set (an environment variable's value), else the value of `key` in `conf`.
pub fn setting_of<'a>(env: Option<&'a str>, conf: &'a str, key: &str) -> Option<&'a str> {
    env.or_else(|| value(conf, key))
}

/// An opt-in switch: whether `key` is `on_value` in system.conf (`fork_text`). The environment variable `env`, when it
/// is set, decides instead: empty or `0` is off, anything else on (for a switch that is on unless `off`, on_value is
/// `off` and the caller negates). Read it once (a `OnceLock`), the files do not change while the scope runs.
pub fn flag(key: &str, env: Option<&str>, on_value: &str) -> bool {
    flag_of(env.and_then(|e| std::env::var(e).ok()).as_deref(), &fork_text(), key, on_value)
}

/// `flag` from the environment variable's value and the text of the files.
pub fn flag_of(env: Option<&str>, conf: &str, key: &str, on_value: &str) -> bool {
    let env = env.map(|v| if v.is_empty() || v == "0" { "off" } else { "on" });
    setting_of(env, conf, key) == Some(on_value)
}

/// An opt-in switch of system.conf (`flag`): its key, the environment variable that overrides it, the value that
/// turns it on.
pub struct Flag {
    pub key: &'static str,
    pub env: Option<&'static str>,
    pub on: &'static str,
}

impl Flag {
    /// The switch now (`flag`); read it once.
    pub fn get(&self) -> bool {
        flag(self.key, self.env, self.on)
    }

    /// The switch for an environment variable's value and the text of the files (`flag_of`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn of(&self, env: Option<&str>, conf: &str) -> bool {
        flag_of(env, conf, self.key, self.on)
    }

    /// Holds the rule of every switch: the image defaults alone apply, the settings file wins over them (also with
    /// another value), without a line the switch is not at its `on` value, and the environment variable overrides
    /// both.
    #[cfg(any(test, feature = "testkit"))]
    pub fn check_both_files(&self) {
        let image = format!("# unit image\n{} = {}\n", self.key, self.on);
        assert!(self.of(None, &fork_text_of("", &image)), "{}: the image default", self.key);
        let settings = format!("{} = something else  # by hand\n", self.key);
        assert!(!self.of(None, &fork_text_of(&settings, &image)), "{}: the settings file wins", self.key);
        assert!(self.of(None, &fork_text_of(&image, "")), "{}: the settings file alone", self.key);
        assert!(!self.of(None, &fork_text_of("", "")), "{}: no line", self.key);
        if self.env.is_some() {
            let set = self.of(Some("1"), &fork_text_of(&settings, ""));
            let zero = self.of(Some("0"), &fork_text_of(&image, ""));
            assert_eq!((set, zero), (self.on == "on", self.on == "off"), "{}: the environment variable", self.key);
        }
    }
}

/// The setups of the slots on the data partition; `oos-mount-data` makes it when it mounts the partition.
pub const SETUPS_DIR: &str = "/oos/setups";

/// OOS's data partition is there: `SETUPS_DIR` is a directory (the scripts of the image ask the same with
/// `[ -d /oos/setups ]`).
pub fn data_partition() -> bool {
    Path::new(SETUPS_DIR).is_dir()
}

/// `/oos/system.conf` when the data partition is there (`data_partition`), else the file in RAM.
pub fn default_path() -> PathBuf {
    if data_partition() {
        PATH.into()
    } else {
        TMP_PATH.into()
    }
}

#[cfg(test)]
mod tests {

    // Break it catches: a fork key (acq.interp, perf.place, acq.prearm) that only /oos/system.conf can set, so the
    // unit image's defaults (/etc/oos/system.conf) do nothing; or an image default that beats the user's setting
    #[test]
    fn fork_keys_take_the_image_default_unless_the_settings_set_them() {
        let image = "acq.interp = fast\nperf.place = on\n";
        let v = |settings: &str, k: &str| super::value(&super::fork_text_of(settings, image), k).map(str::to_string);
        assert_eq!(v("", "acq.interp").as_deref(), Some("fast"));
        assert_eq!(v("perf.place = off\n", "perf.place").as_deref(), Some("off"));
        assert_eq!(v("acq.interp =\n", "acq.interp").as_deref(), Some(""), "an empty value in the settings wins too");
        assert_eq!(v("", "acq.prearm"), None);
    }
    use super::*;

    #[test]
    fn defaults_send_nothing_out() {
        let c = SysConf::default();
        assert!(!c.ntp);
        assert_eq!(c.ntp_server, "dhcp");
        assert_eq!(c.zone(), Tz::utc());
        assert!(c.eth_retry_10m);
        // the top bar shows no address unless the owner switches it on
        assert!(!c.show_addr);
        // no shell on the network unless an image or the user switches SSH on
        assert!(!c.remote_ssh && c.ssh_password);
        // the rear USB port stays a plain port until it ran on a unit (ADR 0010)
        assert!(!c.usb_net);
        // HiSLIP on the scope stays closed until it ran on a unit (ADR 0102)
        assert!(!c.remote_hislip);
        assert_eq!(SysConf::parse("").0, c);
    }

    #[test]
    fn round_trip_keeps_unknown_lines() {
        let mut c = SysConf {
            ntp: true,
            ntp_server: "ptbtime1.ptb.de".into(),
            tz: "CET-1CEST,M3.5.0,M10.5.0/3".into(),
            eth_retry_10m: false,
            show_addr: true,
            ..Default::default()
        };
        (c.remote_web, c.remote_ssh, c.ssh_password, c.remote_mdns, c.usb_net) = (false, true, false, false, true);
        c.remote_hislip = true;
        c.net_name = "lab-scope-3".into();
        let (back, bad) = SysConf::parse(&c.text());
        assert!(bad.is_empty(), "{:?}", bad);
        assert_eq!(back, c);
        let (d, bad) = SysConf::parse("# by hand\nntp = on # comment\n future.key = 7 \n");
        assert!(bad.is_empty() && d.ntp);
        assert!(d.text().contains("\nfuture.key = 7\n"));
        assert_eq!(SysConf::parse(&d.text()).0, d);
        let t = "  # a = 0\na = 1 # c\n\n a =#2\nb\na=x#y\t#z\n";
        assert_eq!((value(t, "a"), value(&t[..20], "a"), value(t, "b")), (Some("x#y"), Some("1"), None));
    }

    #[test]
    fn bad_values_keep_the_default() {
        let (c, bad) = SysConf::parse("ntp = maybe\nntp.server = a b;rm\ntz = Mars+99\neth.retry_10m = 2\nnonsense\n");
        assert_eq!(c, SysConf::default());
        assert_eq!((bad.len(), bad[4].as_str()), (5, "not key = value: nonsense"), "{:?}", bad);
        for s in ["pool.ntp.org", "192.168.1.1", "fe80::1", "time-a.example"] {
            assert!(server_ok(s), "{}", s);
        }
        for s in ["", "-x", ".x", "a/b", "a b", &"x".repeat(64)] {
            assert!(!server_ok(s), "{}", s);
        }
    }

    #[test]
    fn the_name_on_the_network() {
        let c = SysConf::default();
        assert!(c.remote_mdns, "mDNS on by default: it stays on the link");
        assert!(c.net_name.is_empty() && !c.text().contains("net.name"));
        let (d, bad) = SysConf::parse("net.name = Lab-Scope-3\nremote.mdns = off\n");
        assert!(bad.is_empty());
        assert_eq!((d.net_name.as_str(), d.remote_mdns), ("lab-scope-3", false));
        assert!(d.text().contains("\nnet.name = lab-scope-3\n") && d.text().contains("\nremote.mdns = off\n"));
        for bad_name in ["lab scope", "-x", "a.b", "x_y", &"x".repeat(64)] {
            let (e, bad) = SysConf::parse(&format!("net.name = {}\n", bad_name));
            assert_eq!((e.net_name.as_str(), bad.len()), ("", 1), "{}", bad_name);
        }
    }

    // Break it catches: HiSLIP on the scope without an explicit `on` (a file of an older version, a typo), or a
    // switch that is not written back and so is lost at the next save
    #[test]
    fn hislip_needs_an_explicit_on_and_is_kept() {
        for text in ["", "remote.hislip = off\n", "remote.hislip = maybe\n", "remote.vxi11 = on\n"] {
            assert!(!SysConf::parse(text).0.remote_hislip, "{text:?}");
        }
        assert_eq!(SysConf::parse("remote.hislip = maybe\n").1, ["remote.hislip: \"maybe\" not taken"]);
        for (v, on) in [("on", true), ("true", true), ("1", true), ("off", false), ("false", false), ("0", false)] {
            let (c, bad) = SysConf::parse(&format!("remote.hislip = {v}\n"));
            assert!(bad.is_empty() && c.remote_hislip == on, "{v}");
            assert!(c.text().contains(&format!("\nremote.hislip = {}\n", word(on))));
            assert_eq!(SysConf::parse(&c.text()).0, c);
        }
    }

    // Break it catches: a typo in /oos/system.conf that leaves HiSLIP on because an image default switched it on;
    // every word other than on, true or 1 keeps it off (ADR 0102), and the bad line is still reported
    #[test]
    fn an_invalid_hislip_value_is_off_over_an_image_default_of_on() {
        let image = SysConf { remote_hislip: true, ..Default::default() };
        let (c, bad) = SysConf::parse_over(image.clone(), "remote.hislip = maybe\n");
        assert!(!c.remote_hislip);
        assert_eq!(bad, ["remote.hislip: \"maybe\" not taken"]);
        // without the key the image default holds; with a valid word that word
        assert!(SysConf::parse_over(image.clone(), "").0.remote_hislip);
        assert!(!SysConf::parse_over(image, "remote.hislip = off\n").0.remote_hislip);
    }

    #[test]
    fn dhcp_server_round_trip() {
        let c = SysConf { ntp: true, ..Default::default() };
        assert!(c.text().contains("\nntp.server = dhcp\n"));
        assert_eq!(SysConf::parse(&c.text()).0, c);
        // a file of an older version keeps its server; DHCP by hand in any case
        assert_eq!(SysConf::parse("ntp.server = pool.ntp.org\n").0.ntp_server, "pool.ntp.org");
        let (d, bad) = SysConf::parse("ntp.server = DHCP\n");
        assert!(bad.is_empty());
        assert_eq!(d.ntp_server, DHCP);
        assert!(d.text().contains("\nntp.server = dhcp\n"));
    }

    #[test]
    fn dhcp_server_resolves_from_the_lease() {
        let none = |_: &str| None;
        assert_eq!(
            ntp_server("ptbtime1.ptb.de", |_| Some("10.0.0.1".into())),
            ("ptbtime1.ptb.de".into(), NtpOrigin::Set)
        );
        assert_eq!(ntp_server(DHCP, none), ("pool.ntp.org".into(), NtpOrigin::NoDhcp));
        // eth0 first, the first server of the list
        let both = |i: &str| Some(if i == "eth0" { "192.168.1.1 192.168.1.2\n" } else { "10.0.0.1" }.to_string());
        assert_eq!(ntp_server(DHCP, both), ("192.168.1.1".into(), NtpOrigin::Dhcp("eth0")));
        let wlan = |i: &str| (i == "wlan0").then(|| "10.0.0.1\n".to_string());
        assert_eq!(ntp_server(DHCP, wlan), ("10.0.0.1".into(), NtpOrigin::Dhcp("wlan0")));
        // an empty file or one with nothing usable counts as none
        let junk = |i: &str| Some(if i == "eth0" { "" } else { "a;b -x" }.to_string());
        assert_eq!(ntp_server(DHCP, junk), ("pool.ntp.org".into(), NtpOrigin::NoDhcp));
        let skip = |_: &str| Some("bad/one 172.16.0.9".to_string());
        assert_eq!(ntp_server(DHCP, skip).0, "172.16.0.9");
    }

    // option 100 comes from the network: only a valid POSIX zone of at most 60 characters is taken
    #[test]
    fn dhcp_zone_from_the_lease_or_the_fallback() {
        let (c, bad) = SysConf::parse("tz = DHCP\ntz.fallback = CET-1CEST,M3.5.0,M10.5.0/3\n");
        assert!(bad.is_empty(), "{:?}", bad);
        assert_eq!((c.tz.as_str(), c.tz_fallback.as_str()), (DHCP, "CET-1CEST,M3.5.0,M10.5.0/3"));
        assert!(c.text().contains("\ntz = dhcp\ntz.fallback = CET-1CEST,M3.5.0,M10.5.0/3\n"));
        assert_eq!(SysConf::parse(&c.text()).0, c);
        // without a lease the fallback is the zone, also for `zone()`
        assert_eq!(c.zone(), Tz::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap());
        assert!(!SysConf::default().text().contains("tz.fallback"), "the default is not written");
        let (_, bad) = SysConf::parse("tz.fallback = dhcp\n");
        assert_eq!(bad.len(), 1, "the fallback is a zone, not dhcp");
        let fb = "CET-1CEST,M3.5.0,M10.5.0/3";
        let none = |_: &str| None;
        assert_eq!(tz_of("JST-9", fb, |_| Some("EST5".into())), ("JST-9".into(), NtpOrigin::Set));
        assert_eq!(tz_of(DHCP, fb, none), (fb.into(), NtpOrigin::NoDhcp));
        let eth = |i: &str| (i == "eth0").then(|| "EST5EDT,M3.2.0,M11.1.0\n".to_string());
        assert_eq!(tz_of(DHCP, fb, eth), ("EST5EDT,M3.2.0,M11.1.0".into(), NtpOrigin::Dhcp("eth0")));
        let wlan = |i: &str| (i == "wlan0").then(|| "JST-9".to_string());
        assert_eq!(tz_of(DHCP, fb, wlan), ("JST-9".into(), NtpOrigin::Dhcp("wlan0")));
        // what a server must not get through: junk, shell text, a name of the tz database, too long; eth0's bad string
        // falls through to wlan0
        for junk in [
            "",
            "Europe/Amsterdam",
            "CET-1;reboot",
            "CET-1\nntp = off",
            "$(reboot)",
            &format!("<{}>-1", "A".repeat(60)),
            "CET-1CEST,M13.5.0,M10.5.0/3",
            "\u{e9}T-1",
        ] {
            assert_eq!(tz_of(DHCP, fb, |_| Some(junk.to_string())), (fb.into(), NtpOrigin::NoDhcp), "{:?}", junk);
        }
        let both = |i: &str| Some(if i == "eth0" { "nonsense" } else { "JST-9" }.to_string());
        assert_eq!(tz_of(DHCP, fb, both), ("JST-9".into(), NtpOrigin::Dhcp("wlan0")));
    }

    #[test]
    fn saved_and_loaded() {
        let dir = crate::testkit::Scratch::new("sysconf");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("system.conf");
        let _ = std::fs::remove_file(&p);
        assert_eq!(SysConf::load(&p), SysConf::default());
        let c = SysConf { ntp: true, tz: "JST-9".into(), ..Default::default() };
        c.save(&p).unwrap();
        assert_eq!(SysConf::load(&p), c);
        assert!(!dir.join("system.conf.new").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // an image built for one unit (`OOS_UNIT`, /etc/oos/system.conf): clock from NTP, server and zone of the DHCP
    // lease (CET without one) unless the settings name them
    #[test]
    fn unit_image_takes_the_time_from_the_dhcp_server() {
        let (base, bad) = SysConf::image_defaults("net.allow = 192.0.2.0/24\nremote.ssh = on\nntp = on\ntz = dhcp\ntz.fallback = CET-1CEST,M3.5.0,M10.5.0/3\n");
        assert!(bad.is_empty(), "{:?}", bad);
        assert!(
            base.ntp && base.tz == DHCP && base.tz_fallback == "CET-1CEST,M3.5.0,M10.5.0/3" && base.ntp_server == DHCP
        );
        assert_eq!(base.zone(), Tz::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap());
        let lease = |i: &str| (i == "eth0").then(|| "192.0.2.1".to_string());
        let (fresh, _) = SysConf::parse_over(base.clone(), "");
        assert_eq!(ntp_server(&fresh.ntp_server, lease), ("192.0.2.1".into(), NtpOrigin::Dhcp("eth0")));
        let (user, _) = SysConf::parse_over(base, "ntp.server = pool.ntp.org\nremote.telnet = on\n");
        assert_eq!(ntp_server(&user.ntp_server, lease), ("pool.ntp.org".into(), NtpOrigin::Set));
    }

    #[test]
    fn image_defaults_under_the_settings() {
        let image = "# unit\nnet.allow = 192.0.2.0/24\nremote.ssh = on\neth.mac = 02:00:00:00:00:01\n";
        let (base, bad) = SysConf::image_defaults(image);
        assert!(bad.is_empty() && base.remote_ssh && base.ssh_password && base.remote_web);
        // the unit's own keys stay in the image file, not in the settings written later
        assert!(!base.text().contains("net.allow") && !base.text().contains("eth.mac"));
        let (c, _) = SysConf::parse_over(base.clone(), "ntp = on\n");
        assert!(c.ntp && c.remote_ssh);
        let (c, _) = SysConf::parse_over(base, "remote.ssh = off\nssh.password = off\n");
        assert!(!c.remote_ssh && !c.ssh_password);
    }

    // Break it catches: a settings file of a version with telnet (ADR 0054) that no longer loads cleanly, or whose
    // `remote.telnet` line is kept and written again, or that switches SSH on
    #[test]
    fn an_old_telnet_line_is_taken_and_dropped() {
        for v in ["on", "off", "maybe"] {
            let old = format!("ntp = on\nremote.telnet = {} # bring-up\nremote.ssh = off\n", v);
            let (c, bad) = SysConf::parse(&old);
            assert!(bad.is_empty(), "{}: {:?}", v, bad);
            assert!(c.ntp && !c.remote_ssh);
            assert_eq!(c, SysConf { ntp: true, ..Default::default() });
            assert!(!c.text().contains("telnet"), "{}", c.text());
        }
        let (base, bad) = SysConf::image_defaults("net.allow = 192.0.2.0/24\nremote.telnet = off\n");
        assert!(bad.is_empty() && !base.text().contains("telnet"), "{:?}", bad);
        assert!(!SysConf::default().text().contains("telnet"));
    }

    // Break it catches: a settings file that chose a draw path (`acq.pipeline`, before Batch was the only one) that
    // no longer loads cleanly, or whose line is kept and written again
    #[test]
    fn an_old_draw_path_line_is_taken_and_dropped() {
        for v in ["frames", "standard", "batch", ""] {
            let old = format!("ntp = on\nacq.pipeline = {} # the way back\n", v);
            let (c, bad) = SysConf::parse(&old);
            assert!(bad.is_empty(), "{}: {:?}", v, bad);
            assert_eq!(c, SysConf { ntp: true, ..Default::default() });
            assert!(!c.text().contains("pipeline"), "{}", c.text());
        }
    }

    // Break it catches: Remote services > Allowed showing or writing another list than rcS and netacl use (the image's
    // copied into the settings, an empty line not winning, a second line left behind)
    #[test]
    fn net_allow_from_the_settings_or_the_image() {
        assert_eq!(SysConf::default().net_allow(), "");
        let (base, _) = SysConf::image_defaults("net.allow = 192.0.2.0/24\n");
        assert_eq!(base.net_allow(), "192.0.2.0/24");
        assert!(!base.text().contains("net.allow"), "the image's list stays in the image");
        let (mut c, bad) = SysConf::parse_over(base.clone(), "ntp = on\nnet.allow = 10.0.0.0/8 # lab\n");
        assert!(bad.is_empty());
        assert_eq!(c.net_allow(), "10.0.0.0/8");
        assert!(c.text().contains("\nnet.allow = 10.0.0.0/8 # lab\n"), "a line by hand stays as it was");
        c.set_net_allow(Some("192.168.1.0/24"));
        assert_eq!(c.net_allow(), "192.168.1.0/24");
        assert_eq!(c.text().matches("net.allow").count(), 1);
        let (back, _) = SysConf::parse_over(base.clone(), &c.text());
        assert_eq!(back.net_allow(), "192.168.1.0/24");
        assert_eq!(value(&c.text(), "net.allow"), Some("192.168.1.0/24"));
        c.set_net_allow(Some(""));
        assert_eq!(c.net_allow(), "", "an empty line wins over the image, as in oos-conf");
        c.set_net_allow(None);
        assert_eq!(c.net_allow(), "192.0.2.0/24");
        assert!(!c.text().contains("net.allow"));
    }
}
