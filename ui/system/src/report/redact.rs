// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The one redaction of a problem report (ADR 0120, docs/report.md#redaction). Every line passes `Redact::line`:
//! first the words of this unit that are private wherever they stand, then what is private by its form: addresses
//! (IPv6, MAC, IPv4, also glued to a word), names on a network, time zone names, and words shaped like a serial
//! number, a key or a hash. It removes more than it must rather than less.

use super::REMOVED;

/// Keys of `system.conf` and of a setup whose value never goes into a report: names, addresses, passwords, keys, the
/// time zone.
const PRIVATE_PREFIXES: [&str; 6] = ["net.", "ssh.", "wlan.", "wifi.", "eth.", "tz"];
const PRIVATE_PARTS: [&str; 12] =
    ["pass", "psk", "secret", "token", "key", "ssid", "serial", "licen", "mail", "host", "mac", "server"];
/// Names on a network that are public and stay: the project's and the default time server's.
const PUBLIC_NAMES: [&str; 4] = ["github.com", "githubusercontent.com", "github.io", "pool.ntp.org"];
/// Endings of file and device names, which look like names on a network (`oos-ui.log`).
const FILE_ENDS: [&str; 36] = [
    "log", "txt", "json", "conf", "png", "jpg", "bmp", "ppm", "tar", "gz", "setup", "csv", "bin", "rs", "md", "sh",
    "py", "so", "ko", "img", "oosupd", "gel", "html", "css", "js", "new", "old", "tmp", "bak", "args", "stat", "pub",
    "dtb", "auto", "lock", "ctl",
];
/// The first word of a setting of `system.conf`, which a log line quotes (`pacing.clock`).
const KEY_GROUPS: [&str; 21] = [
    "acq", "adc", "afg", "analysis", "autoset", "boot", "cal", "data", "decoders", "dvm", "features", "graphics",
    "greeting", "pacing", "perf", "remote", "trig", "update", "usb", "xdma", "zone",
];
/// The regions of the time zone names (`Europe/Berlin`): a zone says where a scope is.
const TZ_REGIONS: [&str; 11] = [
    "Africa",
    "America",
    "Antarctica",
    "Arctic",
    "Asia",
    "Atlantic",
    "Australia",
    "Europe",
    "Indian",
    "Pacific",
    "Etc",
];

#[derive(Clone, Debug, Default)]
pub struct Redact {
    known: Vec<String>,
    /// the names of settings, in lower case: a log line quotes them (`ch1.vdiv`, `net.allow`), they are no names on a
    /// network
    settings: Vec<String>,
}

impl Redact {
    /// With the private words of this unit: its serial number, MAC address, names, addresses, WLAN names, the time
    /// server and zone, the SSH password. A word of 2 or 3 characters goes only where it stands as a word of its own
    /// (`replace_word`); a single character is not taken, it would remove every letter of its kind.
    pub fn new<I: IntoIterator<Item = String>>(known: I) -> Redact {
        let mut known: Vec<String> =
            known.into_iter().map(|w| w.trim().to_string()).filter(|w| w.chars().count() >= 2).collect();
        // longest first, so a word that holds another goes as a whole
        known.sort_by_key(|w| std::cmp::Reverse(w.len()));
        known.dedup();
        Redact { known, settings: Vec::new() }
    }

    /// The names of the settings of `system.conf` and of the setup (their keys, as the caller reads them from the
    /// files and the tables): they stay where a line quotes them.
    pub fn settings<I: IntoIterator<Item = String>>(mut self, names: I) -> Redact {
        self.settings.extend(names.into_iter().map(|n| n.trim().to_ascii_lowercase()).filter(|n| n.contains('.')));
        self
    }

    /// One line, redacted; control characters become spaces.
    pub fn line(&self, s: &str) -> String {
        let mut s: String = s.chars().map(|c| if c.is_control() && c != '\t' { ' ' } else { c }).collect();
        // A word is found in a run of characters whose lower cases together are its own, so in the lower case of
        // the whole line; most lines hold none of the words and skip the scan of `replace_ci`, which allocates for
        // each character.
        let mut low = lower(&s);
        for w in &self.known {
            if low.contains(&lower(w)) {
                s = replace_ci(&s, w, REMOVED, w.chars().count() < 4);
                low = lower(&s);
            }
        }
        let s = mask(&s, |b, i| {
            userinfo_at(b, i).or_else(|| ipv6_at(b, i)).or_else(|| mac_at(b, i)).or_else(|| ipv4_at(b, i))
        });
        let s = mask(&s, |b, i| name_at(b, i, &self.settings).or_else(|| zone_at(b, i)));
        words(&s)
    }

    /// A `key = value` line of `system.conf` or a setup: a private key keeps its name, not its value; the name of
    /// another key stays as it is (`ch1.vdiv` is no name on a network), its value is redacted.
    pub fn conf_line(&self, l: &str) -> String {
        match l.split_once('=') {
            Some((k, _)) if private_key(k) => format!("{} = {}", k.trim(), REMOVED),
            Some((k, v)) if k.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-# ".contains(&c)) => {
                format!("{}={}", k, self.line(v))
            }
            _ => self.line(l),
        }
    }
}

/// A key whose value is private, also behind a comment sign; a comment with words before its `=` is no key.
pub fn private_key(k: &str) -> bool {
    let k = k.trim().trim_start_matches(['#', ' ']).to_ascii_lowercase();
    !k.contains(char::is_whitespace)
        && (PRIVATE_PREFIXES.iter().any(|p| k.starts_with(p)) || PRIVATE_PARTS.iter().any(|p| k.contains(p)))
}

/// The lower case of each character of `s`, one after the other.
fn lower(s: &str) -> String {
    if s.is_ascii() {
        s.to_ascii_lowercase()
    } else {
        s.chars().flat_map(char::to_lowercase).collect()
    }
}

/// `s` with every occurrence of `w` replaced, case ignored (also of letters that are not ASCII); with `alone` only
/// where no letter or digit stands right before or after it.
fn replace_ci(s: &str, w: &str, by: &str, alone: bool) -> String {
    let lower = |t: &str| t.chars().flat_map(char::to_lowercase).collect::<Vec<char>>();
    let (c, wl) = (s.char_indices().collect::<Vec<_>>(), lower(w));
    let lc: Vec<Vec<char>> = c.iter().map(|&(_, ch)| ch.to_lowercase().collect()).collect();
    let mut out = String::with_capacity(s.len());
    let mut k = 0;
    while k < c.len() {
        // the characters from k whose lower case is `wl`, as many as it takes
        let (mut n, mut got) = (0, 0);
        while got < wl.len() && k + n < c.len() && wl[got..].starts_with(&lc[k + n]) {
            got += lc[k + n].len();
            n += 1;
        }
        let free = |at: Option<&(usize, char)>| at.is_none_or(|x| !x.1.is_alphanumeric());
        let whole = got == wl.len() && n > 0;
        if whole && (!alone || (free(k.checked_sub(1).and_then(|p| c.get(p))) && free(c.get(k + n)))) {
            out.push_str(by);
            k += n;
        } else {
            out.push(c[k].1);
            k += 1;
        }
    }
    out
}

/// `s` with what `at` finds replaced: `at(bytes, i)` gives the bytes to keep, the length of the match after them and
/// what stands for it. A match is ASCII, so it starts and ends between characters.
fn mask(s: &str, at: impl Fn(&[u8], usize) -> Option<(usize, usize, String)>) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (String::with_capacity(s.len()), 0);
    while i < b.len() {
        if let Some((keep, n, r)) = at(b, i) {
            out.push_str(&s[i..i + keep]);
            out.push_str(&r);
            i += keep + n;
            continue;
        }
        let n = s[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&s[i..i + n]);
        i += n;
    }
    out
}

fn word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

fn hex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

/// IPv6 at the start of a run of hex digits, `:` and `.`: from the last (up to four) hex digits before its first
/// colon, with `::` or eight groups, the last of them may be an IPv4 address. Not when a letter, a digit or `_`
/// follows (`board::dho` is a path of Rust, not an address).
fn ipv6_at(b: &[u8], i: usize) -> Option<(usize, usize, String)> {
    let run = |c: u8| hex(c) || c == b':' || c == b'.';
    if !run(b[i]) || (i > 0 && run(b[i - 1])) {
        return None;
    }
    let mut j = i;
    while j < b.len() && run(b[j]) {
        j += 1;
    }
    if j < b.len() && word_byte(b[j]) {
        return None;
    }
    let colon = i + b[i..j].iter().position(|&c| c == b':')?;
    let mut start = colon;
    while start > i && colon - start < 4 && hex(b[start - 1]) {
        start -= 1;
    }
    let mut end = j;
    while end > colon && b[end - 1] == b'.' {
        end -= 1;
    }
    let p = std::str::from_utf8(&b[start..end]).ok()?;
    let v: Vec<&str> = p.split(':').collect();
    if !(p.contains("::") || v.len() == 8) || v.len() < 3 || v.len() > 9 || p.contains(":::") {
        return None;
    }
    let last = v.len() - 1;
    let ok = v.iter().enumerate().all(|(k, g)| {
        (g.len() <= 4 && g.bytes().all(hex)) || (k == last && g.bytes().all(|c| c.is_ascii_digit() || c == b'.'))
    });
    (ok && p.bytes().any(hex)).then(|| (start - i, end - start, "x:x::x".into()))
}

/// A MAC address: six groups of one or two hex digits between `:` or `-`, or three groups of four between dots
/// (`aabb.cc01.0203`); anywhere, also glued to a word.
fn mac_at(b: &[u8], i: usize) -> Option<(usize, usize, String)> {
    let group = |at: usize, max: usize| (at..b.len().min(at + max)).take_while(|&k| hex(b[k])).count();
    let done = |n: usize| Some((0, n, "xx:xx:xx:xx:xx:xx".to_string()));
    // three groups of four between dots
    let dot = |k: usize| b.get(k) == Some(&b'.');
    if group(i, 5) == 4 && dot(i + 4) && group(i + 5, 5) == 4 && dot(i + 9) && group(i + 10, 5) == 4 {
        return done(14);
    }
    let first = group(i, 3);
    if !(1..=2).contains(&first) {
        return None;
    }
    let sep = *b.get(i + first).filter(|c| matches!(c, b':' | b'-'))?;
    let mut at = i + first;
    for _ in 0..5 {
        if b.get(at) != Some(&sep) {
            return None;
        }
        let g = group(at + 1, 3);
        if !(1..=2).contains(&g) {
            return None;
        }
        at += 1 + g;
    }
    done(at - i)
}

/// The user and password of a URL (`smb://name@host`, `ftp://user:pw@host`): after `://`, up to the last `@` before
/// the path (a password may hold a raw `@`).
fn userinfo_at(b: &[u8], i: usize) -> Option<(usize, usize, String)> {
    if !b[i..].starts_with(b"://") {
        return None;
    }
    let authority = b[i + 3..].iter().take(256).take_while(|c| !b"/ \t\"'<>".contains(c)).count();
    let n = b[i + 3..i + 3 + authority].iter().rposition(|&c| c == b'@')?;
    (n > 0).then(|| (3, n, REMOVED.into()))
}

/// IPv4 where a number starts (no digit or dot before it), also glued to a word (`lease198.51.100.7`) or with dashes
/// (`ip-198-51-100-7`), with no digit after it. A number with a leading zero is no part of an address
/// (`00.01.03.00` is a version). A private range keeps its first two numbers (`192.168.x.x`), any other address
/// becomes `x.x.x.x`.
fn ipv4_at(b: &[u8], i: usize) -> Option<(usize, usize, String)> {
    if !b[i].is_ascii_digit() || (i > 0 && (b[i - 1].is_ascii_digit() || b[i - 1] == b'.')) {
        return None;
    }
    let mut o = [0u32; 4];
    let mut at = i;
    let mut sep = b'.';
    for (k, x) in o.iter_mut().enumerate() {
        if k == 1 && b.get(at) == Some(&b'-') {
            sep = b'-';
        }
        if k > 0 {
            if b.get(at) != Some(&sep) {
                return None;
            }
            at += 1;
        }
        let n = (at..b.len().min(at + 4)).take_while(|&p| b[p].is_ascii_digit()).count();
        if !(1..=3).contains(&n) || (n > 1 && b[at] == b'0') {
            return None;
        }
        *x = std::str::from_utf8(&b[at..at + n]).ok()?.parse().ok()?;
        at += n;
    }
    let more = |k: usize| b.get(k).is_some_and(u8::is_ascii_digit);
    if o.iter().any(|&x| x > 255) || (b.get(at) == Some(&sep) && more(at + 1)) {
        return None;
    }
    let private =
        matches!(o, [10 | 127 | 0, ..] | [192, 168, ..] | [169, 254, ..]) || (o[0] == 172 && (16..32).contains(&o[1]));
    let m = if private { format!("{}.{}.x.x", o[0], o[1]) } else { "x.x.x.x".into() };
    Some((0, at - i, m))
}

/// A name on a network: labels of letters, digits and `-` between dots, the last of two letters or more, not a file
/// or device name (`oos-ui.log`, `fe330000.mmc`), not a setting (`settings`, or one of `KEY_GROUPS`), not one of
/// `PUBLIC_NAMES`.
fn name_at(b: &[u8], i: usize, settings: &[String]) -> Option<(usize, usize, String)> {
    // a byte of a character that is not ASCII is part of a label too (`münchen.local`)
    let label = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c >= 0x80;
    if !label(b[i]) || (i > 0 && (label(b[i - 1]) || b[i - 1] == b'.')) {
        return None;
    }
    let mut j = i;
    while j < b.len() && (label(b[j]) || b[j] == b'.') {
        j += 1;
    }
    if j < b.len() && b[j] == b'_' {
        return None;
    }
    while j > i && b[j - 1] == b'.' {
        j -= 1;
    }
    let n = std::str::from_utf8(&b[i..j]).ok()?.to_ascii_lowercase();
    let v: Vec<&str> = n.split('.').collect();
    let tld = v.last()?;
    let device = v[0].len() >= 6 && v[0].bytes().all(hex);
    if v.len() < 2
        || v.iter().any(|l| l.is_empty() || l.len() > 63)
        || tld.len() < 2
        || !tld.bytes().all(|c| c.is_ascii_alphabetic())
        || device
        || FILE_ENDS.contains(tld)
        || KEY_GROUPS.contains(&v[0])
        || settings.contains(&n)
        || PUBLIC_NAMES.iter().any(|p| n == *p || n.ends_with(&format!(".{}", p)))
    {
        return None;
    }
    Some((0, j - i, REMOVED.into()))
}

/// A time zone name, `Region/City` (`Europe/Berlin`, `America/Argentina/Buenos_Aires`).
fn zone_at(b: &[u8], i: usize) -> Option<(usize, usize, String)> {
    if i > 0 && word_byte(b[i - 1]) {
        return None;
    }
    let r = TZ_REGIONS.iter().find(|r| b[i..].starts_with(r.as_bytes()) && b.get(i + r.len()) == Some(&b'/'))?;
    let mut j = i + r.len() + 1;
    while j < b.len() && (word_byte(b[j]) || matches!(b[j], b'/' | b'-' | b'+')) {
        j += 1;
    }
    (j > i + r.len() + 1).then(|| (0, j - i, REMOVED.into()))
}

/// Words shaped like a secret or a serial number: a run of 24 or more base64 characters (`+`, `/`, `-`, `_` too) with
/// capitals, small letters and a digit; and of the words of letters and digits in it, one shaped like a serial number
/// (8 characters or more, capitals and digits only, at least 2 capitals and 4 digits), 12 hex digits (a MAC address
/// without separators), or 16 characters or more with a letter and a digit (a key, a hash, a password).
fn words(s: &str) -> String {
    // the alphabets of base64 and of its URL form
    let blob = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'=' | b'-' | b'_');
    let b64 = mask(s, |b, i| {
        if !blob(b[i]) || (i > 0 && blob(b[i - 1])) {
            return None;
        }
        let j = i + b[i..].iter().take_while(|&&c| blob(c)).count();
        let w = &b[i..j];
        let has = |f: fn(&u8) -> bool| w.iter().any(f);
        (w.len() >= 24 && has(u8::is_ascii_digit) && has(u8::is_ascii_uppercase) && has(u8::is_ascii_lowercase))
            .then(|| (0, j - i, REMOVED.into()))
    });
    mask(&b64, |b, i| {
        if !b[i].is_ascii_alphanumeric() || (i > 0 && b[i - 1].is_ascii_alphanumeric()) {
            return None;
        }
        let j = i + b[i..].iter().take_while(|c| c.is_ascii_alphanumeric()).count();
        let w = &b[i..j];
        let digits = w.iter().filter(|c| c.is_ascii_digit()).count();
        let caps = w.iter().filter(|c| c.is_ascii_uppercase()).count();
        let serial = w.len() >= 8 && caps + digits == w.len() && caps >= 2 && digits >= 4;
        let mac = w.len() == 12 && w.iter().all(|&c| hex(c)) && digits > 0;
        let long = w.len() >= 16 && digits > 0 && digits < w.len();
        (serial || mac || long).then(|| (0, j - i, REMOVED.into()))
    })
}
