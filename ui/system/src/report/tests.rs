// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use crate::testkit::Scratch;

/// The made-up words of a unit: a serial number, a MAC address, its name, an SSID, a password.
const SERIAL: &str = "QXZ7Q000000012";
const MAC: &str = "02:00:00:00:00:3c";

fn redact() -> Redact {
    Redact::new(
        [SERIAL, MAC, "lab-scope-3", "Home Office Net", "abcd-efgh-jkmn-pqrs", "x", ""].into_iter().map(String::from),
    )
}

/// Nothing of what a line may not carry is left in it.
fn clean(s: &str) {
    for bad in [SERIAL, "000000012", "3c", "lab-scope-3", "Home Office", "abcd-efgh", "198.51", "2001:db8", "fe80"] {
        assert!(!s.to_ascii_lowercase().contains(&bad.to_ascii_lowercase()), "{:?} in {:?}", bad, s);
    }
}

#[test]
fn addresses_are_masked() {
    let r = Redact::default();
    for (a, b) in [
        ("link up 192.168.7.0/24 via 10.1.2.0", "link up 192.168.x.x/24 via 10.1.x.x"),
        ("peer 198.51.100.23:5555 closed.", "peer x.x.x.x:5555 closed."),
        ("at 172.20.1.0.", "at 172.20.x.x."),
        ("172.32.1.0 is public", "x.x.x.x is public"),
        // glued to a word
        ("lease198.51.100.7 ip_198.51.100.7 a198.51.100.7", "leasex.x.x.x ip_x.x.x.x ax.x.x.x"),
        ("inet6 fe80::1c2:3ff:fe04:506%eth0 and 2001:db8::7", "inet6 x:x::x%eth0 and x:x::x"),
        ("full 2001:db8:0:0:0:0:0:1 ::ffff:198.51.100.2", "full x:x::x x:x::x"),
        ("[2001:db8::1]:8080 lease2001:db8::5 x=fe80::2", "[x:x::x]:8080 leasex:x::x x=x:x::x"),
        ("hw aa:bb:cc:01:02:03 or AA-BB-CC-01-02-03", "hw xx:xx:xx:xx:xx:xx or xx:xx:xx:xx:xx:xx"),
        (
            "glued mac aa:bb:cc:01:02:03oos bssidaa:bb:cc:01:02:03",
            "glued mac xx:xx:xx:xx:xx:xxoos bssidxx:xx:xx:xx:xx:xx",
        ),
        (
            "bssid=aabbcc010203 mac aabb.cc01.0203 mac aa:bb:cc:1:2:3",
            "bssid=<removed> mac xx:xx:xx:xx:xx:xx mac xx:xx:xx:xx:xx:xx",
        ),
        ("scope.local answered, lab-3.local.", "<removed> answered, <removed>."),
        ("oos-ui: NTP time.home.lan: offset 2 ms", "oos-ui: NTP <removed>: offset 2 ms"),
        ("mount //nas.fritz.box/scope; resolved scope.lab.example.com", "mount //<removed>/scope; resolved <removed>"),
        (
            "tz = Europe/Berlin; time zone America/Argentina/Buenos_Aires (-03)",
            "tz = <removed>; time zone <removed> (-03)",
        ),
        ("serial QXZ7Q000000012 (SN-QXZ7Q000000012)", "serial <removed> (SN-<removed>)"),
        ("key AAAAC3NzaC1lZDI1NTE5AAAAIGh/q2Xz9k/Lmn0pQrSt/UvWxYz12345678 end", "key <removed> end"),
        ("pw 0123456789abcdef0123, token ab12cd34ef56gh78", "pw <removed>, token <removed>"),
        ("url-safe Zm9vYmFy_LTk3NDU-YWJjZGVm-Z2hpams1 end", "url-safe <removed> end"),
        ("host ip-198-51-100-7 and ip-10-1-2-3.", "host ip-x.x.x.x and ip-10.1.x.x."),
        (
            "mount smb://scope@nas/x, ftp://user:hunter2@198.51.100.9/",
            "mount smb://<removed>@nas/x, ftp://<removed>@x.x.x.x/",
        ),
        ("ftp://u:p@ss@nas/x", "ftp://<removed>@nas/x"),
        ("mdns münchen.local and ñandú-lab.home.lan.", "mdns <removed> and <removed>."),
    ] {
        assert_eq!(r.line(a), b, "{}", a);
    }
}

#[test]
fn what_is_no_address_stays() {
    let r = Redact::default();
    for l in [
        "12:34:56.789 oos_ui::board::dho: frame 12 at 2026-12-11",
        "oos-ui 0.2.3 build 20261201-100152 kernel 6.12.40-oos, v0.3.0-rc.1 of dekajoule/oos",
        "fps 29.9 frames 1234 run Run status Trig'd t 12.5 step 33.1 ms",
        "FPGA 0x12345678 DHO924S 4 channels, 250 MHz, SHA256SUMS ok, Ok(Source::Live)",
        "MemTotal: 1012345 kB, load 0.52 0.40 0.31 1/123 4567, depth 1.0E+05",
        "/tmp/oos-ui.log oos-ui.new report.json /sys/devices/platform/fe330000.mmc xdma.ko e.g. a.b",
        "pacing.clock = flip, acq.cadence_log on, https://github.com/dekajoule/oos pool.ntp.org",
        "192.168.x.x x.x.x.x x:x::x xx:xx:xx:xx:xx:xx <removed>",
        "firmware 00.01.03.00, date 2026-12-11-10",
    ] {
        assert_eq!(r.line(l), l);
    }
}

#[test]
fn the_unit_s_own_words_go_wherever_they_stand() {
    let r = redact();
    let l = r.line("name LAB-SCOPE-3 joined Home Office Net, pass abcd-efgh-jkmn-pqrs mac 02-00-00-00-00-3C");
    clean(&l);
    assert_eq!(l, "name <removed> joined <removed>, pass <removed> mac xx:xx:xx:xx:xx:xx");
    // a single letter is not taken: it would remove every letter of its kind
    assert_eq!(r.line("x marks"), "x marks");
    // a short name goes only as a word of its own; a name that is not ASCII in any case
    let r = Redact::new(["Lab".to_string(), "ÜberNet".to_string()]);
    assert_eq!(
        r.line("joined lab, label Lab; übernet ÜBERNET"),
        "joined <removed>, label <removed>; <removed> <removed>"
    );
}

#[test]
fn a_private_key_keeps_its_name_not_its_value() {
    let r = redact();
    let conf = "net.name = lab-scope-3\nnet.allow = 192.168.7.0/24\nntp.server = time.example.org\n\
                ssh.password = on\nwlan.psk = secret\n# OOS setup v1: key = value\n# eth.mac = aa:bb:cc:01:02:03\n\
                licence_key = ABCD-1234\ntz = CET-1CEST,M3.5.0,M10.5.0/3\ntz.fallback = UTC0\ngraphics = gpu\n\
                remote.ssh = on\nch1.label = from 198.51.100.4\nd2.ser.addr_max = 127\npacing.clock = flip\n";
    let out: Vec<String> = conf.lines().map(|l| r.conf_line(l)).collect();
    assert_eq!(
        out,
        [
            "net.name = <removed>",
            "net.allow = <removed>",
            "ntp.server = <removed>",
            "ssh.password = <removed>",
            "wlan.psk = <removed>",
            "# OOS setup v1: key = value",
            "# eth.mac = <removed>",
            "licence_key = <removed>",
            "tz = <removed>",
            "tz.fallback = <removed>",
            "graphics = gpu",
            "remote.ssh = on",
            "ch1.label = from x.x.x.x",
            "d2.ser.addr_max = 127",
            "pacing.clock = flip",
        ]
    );
}

/// Hostile input (ADR 0047): any bytes as a line; the redaction does not panic, and an address or a serial number put
/// into the line anywhere, also right after a letter, `_`, `=`, `/`, `(`, `"` or `:`, is gone afterwards.
#[test]
fn hostile_lines_lose_their_addresses() {
    let r = redact();
    let seeds: [&[u8]; 3] = [
        b"oos-ui: lease 198.51.100.23 from 2001:db8::1 mac aa:bb:cc:01:02:03",
        b"QXZ7Q000000012\tlab-scope-3.local\x00\xff\xfe::",
        "Z\u{fc}rich 198.51.100.200 \u{1f600} 2001:db8:1:2:3:4:5:6".as_bytes(),
    ];
    let addresses = ["198.51.100.77", "aa:bb:cc:44:55:66", "2001:db8:77::9", "nas.home.lan"];
    crate::hostile::run("report::Redact::line", &seeds, 1, |b| {
        let s = String::from_utf8_lossy(b);
        let _ = r.line(&s);
        let _ = r.conf_line(&s);
        let at = s.char_indices().map(|(i, _)| i).nth(s.chars().count() / 2).unwrap_or(s.len());
        let puts = addresses.iter().flat_map(|a| ["x", "_", "=", "/", "(", "\"", ":", " "].map(|p| (p, *a)));
        // a serial number is a word of its own: after a letter it is another word
        let puts = puts.chain(["_", "=", "/", "(", "\"", ":", " "].map(|p| (p, "QXZ7Q000000077")));
        for (p, a) in puts {
            let l = r.line(&format!("{} {}{} {}", &s[..at], p, a, &s[at..]));
            if l.contains(a) {
                return Err(format!("{} left in {:?}", a, l));
            }
        }
        Ok(())
    });
}

fn report() -> Report {
    let mut rep = Report::new(redact(), "0.2.3", 1_765_461_234);
    rep.add("log", "Log", ["start on 198.51.100.23", "name lab-scope-3", "serial QXZ7Q000000012"]);
    rep.add_conf("settings", "System settings", "net.name = lab-scope-3\ngraphics = gpu\n");
    rep
}

#[test]
fn the_report_is_json_and_text_and_holds_nothing_private() {
    let rep = report();
    assert_eq!(rep.created, "2025-12-11T13:00Z", "UTC to the hour");
    let j = crate::json::parse(&rep.json()).unwrap();
    assert_eq!((j.get("schema").and_then(J::str), j.get("version").and_then(J::num)), (Some(SCHEMA), Some(1.0)));
    assert_eq!(j.get("send_to").and_then(J::str), Some(ISSUES));
    let t = rep.text();
    assert!(t.contains("== Log ==\nstart on x.x.x.x\nname <removed>\nserial <removed>\n"), "{}", t);
    assert!(t.contains("graphics = gpu") && t.ends_with(&format!("{}\n", ISSUES)));
    clean(&rep.json());
    clean(&t);
    assert_eq!(rep.preview(), [("Log".to_string(), 49), ("System settings".to_string(), 36)]);
}

#[test]
fn a_long_section_keeps_its_end() {
    let mut rep = report();
    let lines: Vec<String> = (0..5000).map(|i| format!("line {:04} {}", i, "-".repeat(40))).collect();
    rep.add("log", "Log", &lines);
    let s = &rep.sections()[rep.sections().len() - 1];
    assert!(s.lines[0].starts_with('(') && s.lines[0].ends_with("earlier lines left out)"), "{}", s.lines[0]);
    assert_eq!(s.lines.last().unwrap(), &lines[4999]);
    assert!(s.lines.iter().map(|l| l.len() + 1).sum::<usize>() <= SECTION_MAX + 64);
    assert_eq!(rep.sections().iter().filter(|s| s.key == "log").count(), 1, "a key again replaces its section");
}

/// The files of a tar, checked as `tar` reads them: the header's checksum, the size, the padding.
fn untar(t: &[u8]) -> Vec<(String, Vec<u8>, u64)> {
    let mut v = Vec::new();
    let mut at = 0;
    while at + 512 <= t.len() && t[at] != 0 {
        let h = &t[at..at + 512];
        let field =
            |a: usize, n: usize| String::from_utf8_lossy(&h[a..a + n]).trim_end_matches(['\0', ' ']).to_string();
        let octal = |a: usize, n: usize| u64::from_str_radix(&field(a, n), 8).unwrap();
        let sum: u64 = h.iter().enumerate().map(|(i, &b)| if (148..156).contains(&i) { 32 } else { b as u64 }).sum();
        assert_eq!(octal(148, 8), sum, "header checksum");
        assert_eq!(&h[257..263], b"ustar\0");
        let size = octal(124, 12) as usize;
        v.push((field(0, 100), t[at + 512..at + 512 + size].to_vec(), octal(136, 12)));
        at += 512 + size.div_ceil(512) * 512;
    }
    assert_eq!(t.len(), at + 1024, "two empty blocks end it");
    v
}

#[test]
fn the_bundle_is_a_tar_with_checksums() {
    let mut rep = report();
    rep.png(vec![0x89, b'P', b'N', b'G']);
    let b = rep.bundle("oos-report-20251211-1300/../x");
    assert_eq!(b.name, "oos-report-20251211-1300..x.tar", "no folder of its own");
    assert_eq!(b.sha256, sha(&b.bytes));
    let files = untar(&b.bytes);
    let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
    let dir = "oos-report-20251211-1300..x/";
    assert_eq!(names, ["report.json", "report.txt", "screen.png", "SHA256SUMS"].map(|n| format!("{}{}", dir, n)));
    assert!(files.iter().all(|f| f.2 == 1_765_458_000), "the hour as the time of every file");
    let sums = String::from_utf8(files[3].1.clone()).unwrap();
    for (n, data, _) in &files[..3] {
        assert!(sums.contains(&format!("{}  {}", sha(data), &n[dir.len()..])), "{}", n);
    }
    assert_eq!(files[0].1, rep.json().into_bytes());
}

#[test]
fn the_bundle_stays_under_its_limit() {
    let mut rep = report();
    // a screenshot over its own limit never comes in
    rep.png(vec![7; PNG_MAX + 1]);
    assert!(rep.preview().iter().all(|p| p.0 != "Screenshot"));
    assert!(rep.text().contains("screenshot left out: 1048577 bytes"));
    // full sections and a screenshot at its limit: the screenshot goes, the bundle fits
    let big: Vec<String> = (0..4000).map(|i| format!("{:04} {}", i, "\"\\".repeat(30))).collect();
    for key in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"] {
        rep.add(key, "Big", &big);
    }
    rep.png(vec![7; PNG_MAX]);
    let b = rep.bundle("r");
    assert!(b.bytes.len() <= MAX_BYTES, "{}", b.bytes.len());
    assert!(untar(&b.bytes).iter().all(|f| f.0 != "r/screen.png"));
    assert!(String::from_utf8_lossy(&untar(&b.bytes)[1].1).contains("screenshot left out: the report would be"));
}

#[test]
fn the_files_of_the_system_are_read_below_the_root() {
    let root = Scratch::new("report");
    let put = |p: &str, t: &str| {
        let p = root.join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    };
    // nothing there: every line says so
    assert_eq!(software_lines(&root, "0.2.3", None)[1..], ["build -", "release no update installed", "kernel -"]);
    assert_eq!(system_lines(&root), ["uptime -", "load -"]);
    assert_eq!(crash_lines(&root), ["no crash archive"]);
    let sha = "ab".repeat(32);
    put(
        "oos/update/state",
        &format!("current.build 20261201-100152 x\ncurrent.sha256 {}\ncurrent.len 9\ncurrent.release v0.3.0\n", sha),
    );
    put("proc/sys/kernel/osrelease", "6.12.40-oos\n");
    put("proc/uptime", "3725.31 7000.00\n");
    put("proc/meminfo", "MemTotal:        1012345 kB\nMemFree: 1 kB\nMemAvailable:     512345 kB\n");
    put("proc/loadavg", "0.52 0.40 0.31 1/123 4567\n");
    put("sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq", "1800000\n");
    assert_eq!(
        software_lines(&root, "0.2.3", Some("20261201-100152")),
        ["oos-ui 0.2.3", "build 20261201-100152", "release v0.3.0 of dekajoule/oos", "kernel 6.12.40-oos"]
    );
    assert_eq!(
        system_lines(&root),
        [
            "uptime 3725 s",
            "MemTotal: 1012345 kB",
            "MemAvailable: 512345 kB",
            "load 0.52 0.40 0.31 1/123 4567",
            "cpu clocks 1800 MHz"
        ]
    );
    // the newest archive by its number, its files to their limits
    put("oos/crash/2-20261201-aaaa/info", "reason Panic\n");
    put("oos/crash/10-20261205-bbbb/info", "reason Oops\nbuild 20261201-100152\n");
    put("oos/crash/10-20261205-bbbb/dmesg-ramoops-0", &"older\n".repeat(5000));
    put("oos/crash/10-20261205-bbbb/console-ramoops-0", "end of the console\n");
    put("oos/crash/10-20261205-bbbb/other", "not read\n");
    let c = crash_lines(&root);
    assert_eq!(
        c[..4],
        ["archive 10-20261205-bbbb", "--- console-ramoops-0 ---", "end of the console", "--- dmesg-ramoops-0 ---"]
    );
    assert_eq!(c.iter().filter(|l| *l == "older").count(), (16 << 10) / 6);
    assert_eq!(c[c.len() - 3..], ["--- info ---", "reason Oops", "build 20261201-100152"]);
    // the tail of a log starts at a whole line
    put("tmp/oos-ui.log", "first\nsecond\nthird\n");
    assert_eq!(read_tail(&root.join(UI_LOG), 9).unwrap(), "third\n");
    assert_eq!(last_lines("a\nb\nc\n", 2), ["b", "c"]);
}

#[test]
fn the_folder_of_the_tar_is_one_plain_name() {
    let rep = report();
    let stems = [("..", "oos-report"), (".", "oos-report"), ("", "oos-report"), (".hidden", "hidden"), ("../x", "x")];
    // a name that carries a serial number loses it
    for (stem, name) in stems.into_iter().chain([("report-QXZ7Q000000012", "report-removed")]) {
        let b = rep.bundle(stem);
        assert_eq!(b.name, format!("{}.tar", name), "{:?}", stem);
        assert!(untar(&b.bytes).iter().all(|f| f.0.starts_with(&format!("{}/", name))), "{:?}", stem);
    }
}

#[test]
fn the_control_command_writes_only_to_the_reports_and_the_stick() {
    for ok in ["/oos/reports/a.tar", "/mnt/usb/OOS/a.tar"] {
        assert!(path_ok(Path::new(ok)), "{}", ok);
    }
    for bad in [
        "/rigol/data/a.tar",
        "/oos/reports/../system.conf",
        "/mnt/usb/../../rigol/data/a.tar",
        "/oos/reports",
        "/oos/reportsx/a.tar",
        "oos/reports/a.tar",
        "/tmp/a.tar",
    ] {
        assert!(!path_ok(Path::new(bad)), "{}", bad);
    }
}
