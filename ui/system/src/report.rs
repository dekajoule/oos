// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The problem report (docs/report.md, ADR 0120): what a person attaches to an issue. A `Report` holds sections of
//! text lines; every line passes the one redaction (`Redact`) on its way in, so no path leaves a serial number, a
//! network address, a name or a key in it. `Report::bundle` packs it as an uncompressed tar: `report.json` (schema
//! `oos-report`, version 1), `report.txt`, the screenshot `screen.png` and `SHA256SUMS`, at most `MAX_BYTES`. The
//! readers of the system's files take a root folder, so the tests read a scratch folder. Nothing here sends anything.

use crate::json::J;
use std::path::Path;

pub const SCHEMA: &str = "oos-report";
pub const VERSION: u32 = 1;
/// Where a report goes: a person opens an issue there and attaches the file.
pub const ISSUES: &str = "https://github.com/dekajoule/oos/issues/new/choose";
/// The whole bundle at most; above it the screenshot is left out.
pub const MAX_BYTES: usize = 2 << 20;
/// The screenshot at most.
pub const PNG_MAX: usize = 1 << 20;
/// One section's text at most: its last lines are kept.
pub const SECTION_MAX: usize = 32 << 10;
/// Lines of the log.
pub const LOG_LINES: usize = 200;
/// The log of oos-ui (`oos-ui-loop`), the crash archives (docs/boot.md), below the root.
pub const UI_LOG: &str = "tmp/oos-ui.log";
pub const CRASH_DIR: &str = "oos/crash";
/// What stands where something was removed.
pub const REMOVED: &str = "<removed>";

/// Keys of `system.conf` and of a setup whose value never goes into a report: names, addresses, passwords, keys.
const PRIVATE_PREFIXES: [&str; 5] = ["net.", "ssh.", "wlan.", "wifi.", "eth."];
const PRIVATE_PARTS: [&str; 12] =
    ["pass", "psk", "secret", "token", "key", "ssid", "serial", "licen", "mail", "host", "mac", "server"];

/// The one redaction of a report. Every line passes `line`: the words of this unit that are private wherever they
/// stand (`new`), then IPv4, IPv6 and MAC addresses, names that end in `.local`, words shaped like a serial number and
/// long runs of base64 or hex (keys, hashes). An IPv4 address of a private range keeps its first two numbers
/// (`192.168.x.x`), any other becomes `x.x.x.x`.
#[derive(Clone, Debug, Default)]
pub struct Redact {
    known: Vec<String>,
}

impl Redact {
    /// With the private words of this unit: its serial number, MAC address, names, addresses, WLAN names, the SSH
    /// password. A word shorter than 4 characters is not taken: it would match everywhere.
    pub fn new<I: IntoIterator<Item = String>>(known: I) -> Redact {
        let mut known: Vec<String> =
            known.into_iter().map(|w| w.trim().to_string()).filter(|w| w.chars().count() >= 4).collect();
        // longest first, so a word that holds another goes as a whole
        known.sort_by_key(|w| std::cmp::Reverse(w.len()));
        known.dedup();
        Redact { known }
    }

    /// One line, redacted; control characters become spaces.
    pub fn line(&self, s: &str) -> String {
        let mut s: String = s.chars().map(|c| if c.is_control() && c != '\t' { ' ' } else { c }).collect();
        for w in &self.known {
            s = replace_ci(&s, w, REMOVED);
        }
        words(&addresses(&s))
    }

    /// A `key = value` line of `system.conf` or a setup: a private key keeps its name, not its value.
    pub fn conf_line(&self, l: &str) -> String {
        match l.split_once('=') {
            Some((k, _)) if private_key(k) => format!("{} = {}", k.trim(), REMOVED),
            _ => self.line(l),
        }
    }
}

/// A key whose value is private, also behind a comment sign.
pub fn private_key(k: &str) -> bool {
    let k = k.trim().trim_start_matches(['#', ' ']).to_ascii_lowercase();
    // a comment with words before its `=` is no key
    !k.contains(char::is_whitespace)
        && (PRIVATE_PREFIXES.iter().any(|p| k.starts_with(p)) || PRIVATE_PARTS.iter().any(|p| k.contains(p)))
}

/// `s` with every occurrence of `w` replaced, ASCII case ignored.
fn replace_ci(s: &str, w: &str, by: &str) -> String {
    let (low, wl) = (s.to_ascii_lowercase(), w.to_ascii_lowercase());
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    // the lower case keeps every byte where it was: the indices of `low` are those of `s`
    while let Some(i) = low[at..].find(&wl) {
        out.push_str(&s[at..at + i]);
        out.push_str(by);
        at += i + wl.len();
    }
    out.push_str(&s[at..]);
    out
}

fn word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Runs of hex digits, `:`, `.` and `-` that start a word (no letter, digit or `_` before them) and are, or hold
/// between their dashes, an address: masked.
fn addresses(s: &str) -> String {
    let b = s.as_bytes();
    let run = |c: u8| c.is_ascii_hexdigit() || matches!(c, b':' | b'.' | b'-');
    let (mut out, mut i) = (String::with_capacity(s.len()), 0);
    while i < b.len() {
        let start_ok = i == 0 || !word_byte(b[i - 1]);
        if !(start_ok && run(b[i])) {
            let n = s[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&s[i..i + n]);
            i += n;
            continue;
        }
        let mut j = i;
        while j < b.len() && run(b[j]) {
            j += 1;
        }
        // a letter right after it does not save it: privacy before a word that only looks like an address
        let r = &s[i..j];
        if let Some(m) = mac(r) {
            out.push_str(&m);
        } else {
            out.push_str(&r.split('-').map(address).collect::<Vec<_>>().join("-"));
        }
        i = j;
    }
    out
}

/// One piece of a run: an address masked, with the dots and colons that end a sentence kept; else as it was.
fn address(p: &str) -> String {
    let core = p.trim_end_matches(['.', ':']);
    let m = ipv4(p).or_else(|| mac(p)).or_else(|| ipv6(p));
    match m {
        Some(m) => m,
        None if core.len() < p.len() => match ipv4(core).or_else(|| mac(core)).or_else(|| ipv6(core)) {
            Some(m) => m + &p[core.len()..],
            None => p.to_string(),
        },
        None => p.to_string(),
    }
}

fn octets(a: &str) -> Option<[u8; 4]> {
    let v: Vec<&str> = a.split('.').collect();
    if v.len() != 4 || v.iter().any(|o| o.is_empty() || o.len() > 3 || !o.bytes().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let n: Vec<u8> = v.iter().filter_map(|o| o.parse().ok()).collect();
    n.try_into().ok()
}

fn mask4(o: [u8; 4]) -> String {
    let private =
        matches!(o, [10 | 127 | 0, ..] | [192, 168, ..] | [169, 254, ..]) || (o[0] == 172 && (16..32).contains(&o[1]));
    if private {
        format!("{}.{}.x.x", o[0], o[1])
    } else {
        "x.x.x.x".into()
    }
}

/// `a.b.c.d`, also with `:port`.
fn ipv4(p: &str) -> Option<String> {
    let (a, port) = match p.split_once(':') {
        Some((a, port)) if !port.is_empty() && port.bytes().all(|c| c.is_ascii_digit()) => (a, Some(port)),
        Some(_) => return None,
        None => (p, None),
    };
    let m = mask4(octets(a)?);
    Some(port.map_or(m.clone(), |port| format!("{}:{}", m, port)))
}

/// Six pairs of hex digits between `:` or `-`.
fn mac(p: &str) -> Option<String> {
    let sep = if p.contains(':') { ':' } else { '-' };
    let v: Vec<&str> = p.split(sep).collect();
    (v.len() == 6 && v.iter().all(|g| g.len() == 2 && g.bytes().all(|c| c.is_ascii_hexdigit())))
        .then(|| "xx:xx:xx:xx:xx:xx".into())
}

/// Groups of up to four hex digits between colons, with `::` or eight groups; the last may be an IPv4 address, or
/// what is left of one.
fn ipv6(p: &str) -> Option<String> {
    let v: Vec<&str> = p.split(':').collect();
    if !(p.contains("::") || v.len() == 8) || v.len() < 3 || v.len() > 9 || p.contains(":::") {
        return None;
    }
    let last = v.len() - 1;
    let ok = v.iter().enumerate().all(|(i, g)| {
        (g.len() <= 4 && g.bytes().all(|c| c.is_ascii_hexdigit()))
            || (i == last && g.bytes().all(|c| c.is_ascii_digit() || c == b'.'))
    });
    (ok && p.bytes().any(|c| c.is_ascii_hexdigit())).then(|| "x:x::x".into())
}

/// Words that name a unit without being an address: `<name>.local`, a word of capitals and digits shaped like a
/// serial number (8 characters or more, at least 2 capitals and 4 digits), and a run of 24 or more base64 or hex
/// characters with a letter and a digit (a key, a hash, a password).
fn words(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), String::with_capacity(s.len()), 0);
    let name = |c: u8| word_byte(c) || matches!(c, b'.' | b'-');
    let blob = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'=');
    while i < b.len() {
        let after = |f: &dyn Fn(u8) -> bool| i == 0 || !f(b[i - 1]);
        // a name with dots and dashes
        if name(b[i]) && after(&name) {
            let mut j = i;
            while j < b.len() && name(b[j]) {
                j += 1;
            }
            let n = &s[i..j];
            let bare = n.trim_end_matches('.');
            if bare.len() > 6 && bare.to_ascii_lowercase().ends_with(".local") {
                out.push_str(REMOVED);
                out.push_str(".local");
                out.push_str(&n[bare.len()..]);
                i = j;
                continue;
            }
        }
        if !(blob(b[i]) && after(&blob)) {
            let n = s[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&s[i..i + n]);
            i += n;
            continue;
        }
        // one word of letters, digits, `+` and `=`
        let mut j = i;
        while j < b.len() && blob(b[j]) {
            j += 1;
        }
        let w = &s[i..j];
        let (digits, caps) = (w.bytes().filter(u8::is_ascii_digit).count(), w.bytes().filter(u8::is_ascii_uppercase));
        let serial = w.len() >= 8
            && w.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            && caps.count() >= 2
            && digits >= 4;
        let long = w.len() >= 24 && digits > 0 && w.bytes().any(|c| c.is_ascii_alphabetic());
        out.push_str(if serial || long { REMOVED } else { w });
        i = j.max(i + 1);
    }
    out
}

/// A section of the report: its key in `report.json`, its title and its lines (redacted).
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub key: &'static str,
    pub title: &'static str,
    pub lines: Vec<String>,
}

/// A report being put together. Its sections and the screenshot only come in through `add`, `add_conf` and `png`,
/// so every line has passed the redaction.
#[derive(Clone, Debug)]
pub struct Report {
    redact: Redact,
    /// UTC to the hour: `2026-12-11T14:00Z`
    pub created: String,
    /// the hour as Unix time, for the tar
    hour: i64,
    pub oos: String,
    sections: Vec<Section>,
    png: Option<Vec<u8>>,
}

/// A packed report: the tar, its SHA-256 in hex, and its file name.
#[derive(Clone, Debug, PartialEq)]
pub struct Bundle {
    pub name: String,
    pub bytes: Vec<u8>,
    pub sha256: String,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

fn sha(b: &[u8]) -> String {
    hex(&oos_hal::update::hash::sha256(b))
}

impl Report {
    /// An empty report of `oos` (the version) at Unix time `unix`, which is kept to the hour only.
    pub fn new(redact: Redact, oos: &str, unix: i64) -> Report {
        let hour = unix.div_euclid(3600) * 3600;
        let (y, m, d) = crate::clock::civil_from_days(hour.div_euclid(86400));
        let created = format!("{:04}-{:02}-{:02}T{:02}:00Z", y, m, d, hour.rem_euclid(86400) / 3600);
        Report { redact, created, hour, oos: redact_free(oos), sections: Vec::new(), png: None }
    }

    /// A section of lines; above `SECTION_MAX` its last lines are kept, with a line that says how many were left out.
    pub fn add<S: AsRef<str>>(&mut self, key: &'static str, title: &'static str, lines: impl IntoIterator<Item = S>) {
        let lines: Vec<String> = lines.into_iter().map(|l| self.redact.line(l.as_ref())).collect();
        self.push(key, title, lines);
    }

    /// A section of `key = value` text (`system.conf`, a setup): private keys keep their name, not their value.
    pub fn add_conf(&mut self, key: &'static str, title: &'static str, text: &str) {
        let lines: Vec<String> = text.lines().map(|l| self.redact.conf_line(l)).collect();
        self.push(key, title, lines);
    }

    fn push(&mut self, key: &'static str, title: &'static str, mut lines: Vec<String>) {
        let mut size = 0;
        let keep = lines.iter().rev().take_while(|l| {
            size += l.len() + 1;
            size <= SECTION_MAX
        });
        let keep = keep.count();
        if keep < lines.len() {
            let gone = lines.len() - keep;
            lines.drain(..gone);
            lines.insert(0, format!("({} earlier lines left out)", gone));
        }
        self.sections.retain(|s| s.key != key);
        self.sections.push(Section { key, title, lines });
    }

    /// The screenshot; one larger than `PNG_MAX` is left out, and the report says so.
    pub fn png(&mut self, png: Vec<u8>) {
        if png.len() > PNG_MAX {
            self.note(&format!("screenshot left out: {} bytes", png.len()));
        } else {
            self.png = Some(png);
        }
    }

    /// One more line of the section Notes: what the report left out and why.
    pub fn note(&mut self, l: &str) {
        let l = self.redact.line(l);
        match self.sections.iter_mut().find(|s| s.key == "notes") {
            Some(s) => s.lines.push(l),
            None => self.push("notes", "Notes", vec![l]),
        }
    }

    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// `report.json`: schema, version, time, the version of OOS, the sections, the screenshot's size and checksum.
    pub fn json(&self) -> String {
        let sections = self
            .sections
            .iter()
            .map(|s| {
                J::obj(&[
                    ("key", J::s(s.key)),
                    ("title", J::s(s.title)),
                    ("lines", J::Arr(s.lines.iter().map(|l| J::s(l)).collect())),
                ])
            })
            .collect();
        let files = self
            .png
            .iter()
            .map(|p| {
                J::obj(&[("name", J::s("screen.png")), ("bytes", J::Num(p.len() as f64)), ("sha256", J::s(&sha(p)))])
            })
            .collect();
        let j = J::obj(&[
            ("schema", J::s(SCHEMA)),
            ("version", J::Num(VERSION as f64)),
            ("created", J::s(&self.created)),
            ("oos", J::s(&self.oos)),
            ("sections", J::Arr(sections)),
            ("files", J::Arr(files)),
            ("send_to", J::s(ISSUES)),
        ]);
        format!("{}\n", j)
    }

    /// `report.txt`: the same for a person.
    pub fn text(&self) -> String {
        let mut t = format!("OOS problem report ({} v{})\nOOS {}, made {}\n", SCHEMA, VERSION, self.oos, self.created);
        t.push_str("Contains no serial numbers, network addresses, names or keys.\n");
        for s in &self.sections {
            t.push_str(&format!("\n== {} ==\n", s.title));
            for l in &s.lines {
                t.push_str(l);
                t.push('\n');
            }
        }
        t.push_str(&format!("\nAttach this file to an issue: {}\n", ISSUES));
        t
    }

    /// The titles of the sections and their sizes in bytes, the screenshot last: what the preview shows.
    pub fn preview(&self) -> Vec<(String, usize)> {
        let mut v: Vec<(String, usize)> =
            self.sections.iter().map(|s| (s.title.to_string(), s.lines.iter().map(|l| l.len() + 1).sum())).collect();
        if let Some(p) = &self.png {
            v.push(("Screenshot".into(), p.len()));
        }
        v
    }

    /// The tar `<stem>.tar` with the folder `<stem>/`: `report.json`, `report.txt`, `screen.png`, `SHA256SUMS`. When
    /// it would be larger than `MAX_BYTES`, without the screenshot.
    pub fn bundle(&self, stem: &str) -> Bundle {
        let stem: String = stem.chars().filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c)).take(60).collect();
        let mut r = self.clone();
        loop {
            let (json, text) = (r.json(), r.text());
            let mut files: Vec<(&str, &[u8])> = vec![("report.json", json.as_bytes()), ("report.txt", text.as_bytes())];
            if let Some(p) = &r.png {
                files.push(("screen.png", p));
            }
            let sums: String = files.iter().map(|(n, b)| format!("{}  {}\n", sha(b), n)).collect();
            files.push(("SHA256SUMS", sums.as_bytes()));
            let mut tar = Vec::new();
            for (n, b) in &files {
                tar_file(&mut tar, &format!("{}/{}", stem, n), b, r.hour);
            }
            tar.extend([0u8; 1024]);
            if tar.len() > MAX_BYTES && r.png.is_some() {
                r.png = None;
                r.note("screenshot left out: the report would be larger than 2 MiB");
                continue;
            }
            let sha256 = sha(&tar);
            return Bundle { name: format!("{}.tar", stem), bytes: tar, sha256 };
        }
    }
}

/// A version text of our own build: only what a version has.
fn redact_free(v: &str) -> String {
    v.chars().filter(|c| c.is_ascii_alphanumeric() || "-+._".contains(*c)).take(40).collect()
}

/// One file of a ustar archive (POSIX 1003.1-1988): its 512-byte header, its bytes, padded to 512.
fn tar_file(out: &mut Vec<u8>, name: &str, data: &[u8], mtime: i64) {
    let mut h = [0u8; 512];
    let put = |h: &mut [u8; 512], at: usize, v: &[u8]| h[at..at + v.len()].copy_from_slice(v);
    put(&mut h, 0, &name.as_bytes()[..name.len().min(99)]);
    put(&mut h, 100, b"0000644\0");
    put(&mut h, 108, b"0000000\0");
    put(&mut h, 116, b"0000000\0");
    put(&mut h, 124, format!("{:011o}\0", data.len()).as_bytes());
    put(&mut h, 136, format!("{:011o}\0", mtime.max(0)).as_bytes());
    put(&mut h, 148, b"        ");
    h[156] = b'0';
    put(&mut h, 257, b"ustar\0");
    put(&mut h, 263, b"00");
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    put(&mut h, 148, format!("{:06o}\0 ", sum).as_bytes());
    out.extend_from_slice(&h);
    out.extend_from_slice(data);
    out.resize(out.len().div_ceil(512) * 512, 0);
}

/// The last `max` bytes of a file, from the first whole line on, as text; None when it cannot be read.
pub fn read_tail(path: &Path, max: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let from = len.saturating_sub(max);
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut b = Vec::new();
    f.take(max).read_to_end(&mut b).ok()?;
    let t = String::from_utf8_lossy(&b).into_owned();
    Some(if from > 0 { t.split_once('\n').map_or(String::new(), |x| x.1.to_string()) } else { t })
}

/// The last `n` lines of a text.
pub fn last_lines(text: &str, n: usize) -> Vec<&str> {
    let v: Vec<&str> = text.lines().collect();
    v[v.len().saturating_sub(n)..].to_vec()
}

fn read_in(root: &Path, p: &str) -> Option<String> {
    std::fs::read_to_string(root.join(p)).ok().map(|s| s.trim().to_string())
}

/// The software: the version of oos-ui, the build, the release of the image in `recovery` (`oos-update status`), the
/// kernel's release (not `/proc/version`, which names the computer it was built on).
pub fn software_lines(root: &Path, oos: &str, build: Option<&str>) -> Vec<String> {
    let release = match read_in(root, "oos/update/state") {
        None => "no update installed".to_string(),
        Some(t) => match oos_hal::update::State::parse(&t).current.and_then(|e| e.release) {
            Some(r) => format!("{} of dekajoule/oos", r),
            None => "not a checked release".into(),
        },
    };
    vec![
        format!("oos-ui {}", oos),
        format!("build {}", build.unwrap_or("-")),
        format!("release {}", release),
        format!("kernel {}", read_in(root, "proc/sys/kernel/osrelease").unwrap_or("-".into())),
    ]
}

/// Uptime, memory, load and the CPU clocks, from `root`/proc and /sys.
pub fn system_lines(root: &Path) -> Vec<String> {
    let mut v = Vec::new();
    let up = read_in(root, "proc/uptime").and_then(|t| t.split_whitespace().next()?.parse::<f64>().ok());
    v.push(up.map_or("uptime -".into(), |s| format!("uptime {} s", s as u64)));
    let mem = read_in(root, "proc/meminfo").unwrap_or_default();
    for k in ["MemTotal:", "MemAvailable:"] {
        if let Some(l) = mem.lines().find(|l| l.starts_with(k)) {
            v.push(l.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    }
    if let Some(l) =
        read_in(root, "proc/self/status").and_then(|t| t.lines().find(|l| l.starts_with("VmRSS:")).map(String::from))
    {
        v.push(format!("oos-ui {}", l.split_whitespace().collect::<Vec<_>>().join(" ")));
    }
    v.push(format!("load {}", read_in(root, "proc/loadavg").unwrap_or("-".into())));
    let clocks: Vec<String> = (0..8)
        .map_while(|n| read_in(root, &format!("sys/devices/system/cpu/cpu{}/cpufreq/scaling_cur_freq", n)))
        .map(|k| format!("{} MHz", k.parse::<u64>().unwrap_or(0) / 1000))
        .collect();
    if !clocks.is_empty() {
        v.push(format!("cpu clocks {}", clocks.join(", ")));
    }
    v
}

/// The newest crash archive (`/oos/crash/<n>-<time>-<checksum>`, the highest `n`): its `info`, the end of its dmesg
/// records (16 KiB in all) and of its console (4 KiB).
pub fn crash_lines(root: &Path) -> Vec<String> {
    let dir = root.join(CRASH_DIR);
    let newest = std::fs::read_dir(&dir).ok().and_then(|d| {
        d.flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                Some((name.split('-').next()?.parse::<u64>().ok()?, name))
            })
            .max()
    });
    let Some((_, name)) = newest else { return vec!["no crash archive".into()] };
    let a = dir.join(&name);
    let mut v = vec![format!("archive {}", name)];
    let mut files: Vec<String> = std::fs::read_dir(&a)
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    files.sort();
    let dmesg = files.iter().filter(|f| f.starts_with("dmesg-")).count().max(1) as u64;
    for f in &files {
        let max = match f.as_str() {
            "info" => 4 << 10,
            f if f.starts_with("dmesg-") => (16 << 10) / dmesg,
            f if f.starts_with("console-") => 4 << 10,
            _ => continue,
        };
        v.push(format!("--- {} ---", f));
        v.extend(read_tail(&a.join(f), max).unwrap_or_default().lines().map(String::from));
    }
    v
}

#[cfg(test)]
mod tests;
