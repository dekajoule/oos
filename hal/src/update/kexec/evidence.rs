// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What a kexec start leaves behind for the next start to read (docs/update.md, "Kexec evidence"). A start that is cut
//! by the hardware watchdog or hangs between the jump and rcS leaves no console and no log: the scope restarts, and
//! nothing says whether the load failed, the jump never came, or the new kernel died. So the updater keeps a small text
//! file per kexec start on /oos (`kexec-evidence.0`, the newest, to `.2`): the sizes, the tool's output (kexec-tools
//! runs with `-d`), a marker written while /oos is still writable right before the data partition is closed for the
//! jump, the watchdog handoff state, and the line the new kernel adds once it reached rcS. `oos-update status` and
//! System > Update tell what that file says (`describe`, `brief`).
//!
//! The evidence is a help, never a condition: every write is best effort and returns the failure instead of failing
//! the start, nothing is retried, nothing waits, and nothing is written when /oos is not the mounted data partition
//! (the directory would be the initramfs' RAM, gone at the next start). It is bounded: `KEEP` files of at most
//! `FILE_MAX` bytes (the tool's output keeps its tail), each replaced in one step (`fsutil::write_atomic`), the older
//! ones shifted by rename, so at most `KEEP` files and the one being written, 64 KiB, are ever on the partition.

use super::watchdog::{Host, System};
use crate::fsutil::{write_atomic, DirSync, Opts};
use std::path::{Path, PathBuf};

/// The data partition.
const DATA: &str = "/oos";
/// The files `kexec-evidence.0` (newest) to `kexec-evidence.<KEEP - 1>`, next to the update state.
pub const FILE: &str = "kexec-evidence";
/// How many starts are kept.
pub const KEEP: usize = 3;
/// The size of one file at most; `KEEP` of them and the one being written make 64 KiB.
pub const FILE_MAX: usize = 16 << 10;
/// The longest line of the header; a longer one is cut.
const LINE_MAX: usize = 160;
/// The most header lines; a later one is dropped.
const HEAD_MAX: usize = 24;
/// Between the header and the tool's output.
const SEPARATOR: &str = "--- kexec output (tail)";

/// Where the evidence goes: a directory of the update state.
pub struct Evidence {
    dir: PathBuf,
}

impl Evidence {
    /// The evidence next to `state`, with the mounts as `/proc/mounts` shows them. None when the state is on the data
    /// partition and that is not mounted (a directory of the initramfs then, gone at the next start), or the directory
    /// is not there: it is never created. A state elsewhere (`--state` of a test) is its own directory.
    pub fn allowed(state: &Path, mounts: &str) -> Option<Evidence> {
        Self::allowed_at(Path::new(DATA), state, mounts)
    }

    fn allowed_at(data: &Path, state: &Path, mounts: &str) -> Option<Evidence> {
        let dir = state.parent()?;
        let mounted = mounts.lines().any(|l| l.split_whitespace().nth(1).map(Path::new) == Some(data));
        if dir.starts_with(data) && !mounted {
            return None;
        }
        dir.is_dir().then(|| Evidence { dir: dir.to_path_buf() })
    }

    /// `allowed` with the running system's mounts.
    pub fn for_state(state: &Path) -> Option<Evidence> {
        Self::allowed(state, &std::fs::read_to_string("/proc/mounts").unwrap_or_default())
    }

    fn path(&self, n: usize) -> PathBuf {
        self.dir.join(format!("{}.{}", FILE, n))
    }

    /// The text of the newest file, with the boot it is read in (`describe`).
    pub fn newest(&self) -> Option<String> {
        use std::io::Read;
        let path = self.path(0);
        // a regular file only (a link could name anything), and no more than twice what a file may hold
        if !std::fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let mut b = Vec::new();
        std::fs::File::open(&path).ok()?.take(2 * FILE_MAX as u64).read_to_end(&mut b).ok()?;
        Some(String::from_utf8_lossy(&b).into_owned())
    }

    /// A new kexec start: the older files move one place on (the oldest goes), the newest is this one. Err: what failed,
    /// for the report; the start goes on.
    pub fn begin(&self, head: &[String]) -> Option<String> {
        let shift = || -> std::io::Result<()> {
            for n in (0..KEEP - 1).rev() {
                match std::fs::rename(self.path(n), self.path(n + 1)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
            self.write(0, &Doc { head: head.to_vec(), tail: String::new() })
        };
        shift().err().map(|e| format!("kexec evidence: {}", e))
    }

    /// Lines for the header of the newest file, and the tool's output when there is one (its tail is kept). A file
    /// that is not there is started. Never fails the start: Err is the text to report.
    pub fn mark(&self, lines: &[String], output: Option<&str>) -> Option<String> {
        let mut doc = self.newest().map(|t| Doc::parse(&t)).unwrap_or_default();
        doc.head.extend_from_slice(lines);
        if let Some(o) = output {
            doc.tail = scrub(o);
        }
        self.write(0, &doc).err().map(|e| format!("kexec evidence: {}", e))
    }

    /// The new kernel's line, once: only to a start whose jump marker is there and which has not been answered yet.
    pub fn arrived(&self, line: &str) -> Option<String> {
        let doc = Doc::parse(&self.newest()?);
        if doc.field("jump").is_none() || doc.field("arrived").is_some() {
            return None;
        }
        self.mark(&[format!("arrived={}", line)], None)
    }

    fn write(&self, n: usize, doc: &Doc) -> std::io::Result<()> {
        let o = Opts { mode: Some(0o600), dir_sync: DirSync::BestEffort, ..Opts::default() };
        write_atomic(&self.path(n), doc.render().as_bytes(), &o)
    }
}

/// A file as text: header lines (`key=value`) above the tool's output.
#[derive(Debug, Default, PartialEq)]
struct Doc {
    head: Vec<String>,
    tail: String,
}

impl Doc {
    fn parse(text: &str) -> Doc {
        match text.split_once(&format!("{}\n", SEPARATOR)) {
            Some((h, t)) => Doc { head: h.lines().map(String::from).collect(), tail: t.to_string() },
            None => Doc { head: text.lines().map(String::from).collect(), tail: String::new() },
        }
    }

    /// The first `key=` of the header, its value.
    fn field(&self, key: &str) -> Option<&str> {
        self.head.iter().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
    }

    /// At most `FILE_MAX` bytes: the header cut to `HEAD_MAX` lines of `LINE_MAX`, the output to what room is left,
    /// from its end.
    fn render(&self) -> String {
        let mut s = String::new();
        for l in self.head.iter().take(HEAD_MAX) {
            s.push_str(cut(&l.replace(['\n', '\r'], " "), LINE_MAX));
            s.push('\n');
        }
        s.push_str(SEPARATOR);
        s.push('\n');
        let room = FILE_MAX.saturating_sub(s.len());
        s.push_str(tail(&self.tail, room));
        s
    }
}

/// The tool's output without the lines that name the kernel command line or the files it loads: `-d` prints
/// `command_line: <the whole command line>`, and the command line can hold what identifies a scope; the evidence is
/// clear text that people post.
fn scrub(out: &str) -> String {
    let drop = |l: &str| {
        let t = l.trim_start();
        l.contains("command_line:") || l.contains("command-line") || t.starts_with("dtb:") || t.starts_with("initrd:")
    };
    out.lines().filter(|l| !drop(l)).map(|l| format!("{}\n", l)).collect()
}

/// The first `n` bytes of `s` or less, at a character boundary.
fn cut(s: &str, n: usize) -> &str {
    let mut end = n.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// The last `n` bytes of `s` or less, at a character boundary.
fn tail(s: &str, n: usize) -> &str {
    let mut start = s.len().saturating_sub(n);
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

/// The moment, as the lines of the header give it: wall clock (the scope has no battery clock, so it may be 1970 at
/// the start), seconds since the kernel started, and the start's identity, the first eight characters of its boot id.
pub fn stamp() -> String {
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("unix={} up={:.1} boot={}", unix, crate::bootstatus::uptime(), boot())
}

/// The first eight characters of the running kernel's boot id (empty where there is none).
pub fn boot() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default().trim().chars().take(8).collect()
}

/// The header of a new kexec start of `build` with these sizes.
pub fn attempt(build: &str, kernel: usize, initrd: usize, tree: usize) -> Vec<String> {
    vec![
        format!("build={}", build),
        format!("payload={} kernel={} initrd={} tree={}", kernel + initrd + tree, kernel, initrd, tree),
        format!("begin={}", stamp()),
    ]
}

/// The flags of kexec-tools worth keeping (not the paths, not the command line).
pub fn tool_flags(args: &[String]) -> String {
    let flags: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| matches!(*a, "-c" | "-i" | "-d" | "-l") || a.starts_with("--mem-min="))
        .collect();
    format!("tool={}", flags.join(" "))
}

/// The state of the watchdog handoff as the updater sees it right before the jump: the kicker told to let go and
/// the updater holding the device, a kicker running that was not asked, or no kicker (`boot.watchdog` off).
pub fn watchdog_text(kicker: bool, paused: bool) -> &'static str {
    match (kicker, paused) {
        (true, true) => "watchdog=handed over (kicker paused, the updater pings)",
        (true, false) => "watchdog=kicker running, not handed over",
        (false, _) => "watchdog=no kicker running",
    }
}

/// `watchdog_text` of the running system.
pub fn watchdog_now() -> &'static str {
    let w = System { signal: |_, _| {} };
    watchdog_text(w.kicker().is_some(), w.paused())
}

/// What a start came to, as far as the file knows (`outcome`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    /// kexec-tools or the loader failed: the start did not begin.
    LoadFailed,
    /// loaded, but no jump marker: the start ended before the jump, this build kept running.
    NoJump,
    /// the jump marker was written, and the new kernel added its line.
    Arrived,
    /// the marker was written by the boot that reads it: the jump did not happen (or returned).
    NotTaken,
    /// the marker was written by an earlier boot and the new kernel never said it arrived: a reset or hang after the
    /// jump, or a build that does not write the line.
    Silent,
}

fn outcome(doc: &Doc, boot_now: &str) -> Outcome {
    let boot_of = |v: &str| v.rsplit_once("boot=").map(|(_, b)| b.to_string());
    if doc.field("load").is_some_and(|l| l.starts_with("failed")) {
        Outcome::LoadFailed
    } else if let Some(j) = doc.field("jump") {
        if doc.field("arrived").is_some() {
            Outcome::Arrived
        } else if boot_of(j).is_some_and(|b| !b.is_empty() && b == boot_now) {
            Outcome::NotTaken
        } else {
            Outcome::Silent
        }
    } else {
        Outcome::NoJump
    }
}

/// The outcome of the newest file's text, read in the boot `boot_now`.
pub fn outcome_of(text: &str, boot_now: &str) -> Outcome {
    outcome(&Doc::parse(text), boot_now)
}

/// The one line of `oos-update status` ("last kexec"): the outcome in words, the build, the payload, the watchdog.
pub fn describe(text: &str, boot_now: &str) -> String {
    let doc = Doc::parse(text);
    let what = match outcome(&doc, boot_now) {
        Outcome::LoadFailed => "the load failed, nothing started",
        Outcome::NoJump => "loaded, but the jump marker was never written: the start ended before the jump",
        Outcome::Arrived => "jumped, and the new kernel reached rcS",
        Outcome::NotTaken => "the jump marker was written, but this boot is the one that wrote it: the jump did not happen",
        Outcome::Silent => "jumped, but the new kernel never reported: a reset or hang after the jump (or a restart after a failed one)",
    };
    let get = |k: &str| doc.field(k).map(|v| format!(", {} {}", k, v)).unwrap_or_default();
    let payload = doc
        .field("payload")
        .and_then(|p| p.split(' ').next())
        .map_or(String::new(), |p| format!(", payload {} bytes", p));
    let wd = doc.field("watchdog").map(|w| format!(", watchdog {}", w)).unwrap_or_default();
    format!("{}{}{}{}{}", what, get("build"), payload, get("tool"), wd)
}

/// A short form of `describe` for the small dialog of System > Update (at most 43 characters).
pub fn brief(text: &str, boot_now: &str) -> String {
    match outcome_of(text, boot_now) {
        Outcome::LoadFailed => "Last kexec: load failed",
        Outcome::NoJump => "Last kexec: ended before the jump",
        Outcome::Arrived => "Last kexec: arrived",
        Outcome::NotTaken => "Last kexec: jump did not happen",
        Outcome::Silent => "Last kexec: no sign after the jump",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("oos-kexec-evidence-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn ev(d: &Path) -> Evidence {
        Evidence::allowed(&d.join("state"), "").unwrap()
    }

    fn files(d: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    // Break it catches: a file without its bound (a tool that prints without end, a header that grows), which would
    // fill the small data partition across many failed starts, or a bound that keeps the start of the output, where
    // the last lines before the failure are not
    #[test]
    fn a_file_is_bounded_and_keeps_the_end_of_the_output() {
        let d = dir("bound");
        let e = ev(&d);
        assert_eq!(e.begin(&attempt("1a2b3c4d", 27_159_040, 57_611_256, 94_618)), None);
        let out = format!("{}last words\n", "segment 0x1000\n".repeat(50_000));
        let lines: Vec<String> = (0..100).map(|i| format!("line{}={}", i, "x".repeat(1000))).collect();
        assert_eq!(e.mark(&lines, Some(&out)), None);
        let text = std::fs::read_to_string(e.path(0)).unwrap();
        assert!(text.len() <= FILE_MAX, "{}", text.len());
        assert!(text.ends_with("last words\n"));
        assert!(text.lines().all(|l| l.len() <= LINE_MAX.max(SEPARATOR.len()) || !l.starts_with("line")));
        assert_eq!(text.lines().take_while(|l| *l != SEPARATOR).count(), HEAD_MAX);
        const _: () = assert!(KEEP * FILE_MAX + FILE_MAX <= 64 << 10);
    }

    // Break it catches: the kernel command line (`-d` prints it, and the loaded files' paths) kept in a file that
    // people post
    #[test]
    fn the_command_line_and_paths_are_not_kept() {
        let d = dir("scrub");
        let e = ev(&d);
        let out = "kernel: 0x1000\ncommand_line: console=ttyFIQ0 androidboot.serialno=SECRET root=/dev/ram\n  dtb: /tmp/oos-kexec/tree.dtb\ninitrd: /tmp/oos-kexec/initrd\nsegment[2] 0x2000\nlast words\n";
        assert_eq!(e.mark(&["load=ok".into()], Some(out)), None);
        let t = e.newest().unwrap();
        assert!(!t.contains("SECRET") && !t.contains("command_line") && !t.contains("/tmp/oos-kexec"), "{}", t);
        assert!(t.contains("kernel: 0x1000\nsegment[2] 0x2000\nlast words\n"), "{}", t);
    }

    // Break it catches: a read of a file of any size, or one that follows a link to somewhere else
    #[test]
    fn only_a_regular_file_of_bounded_size_is_read() {
        let d = dir("read");
        let e = ev(&d);
        std::fs::write(e.path(0), "x".repeat(10 * FILE_MAX)).unwrap();
        assert_eq!(e.newest().unwrap().len(), 2 * FILE_MAX);
        std::fs::remove_file(e.path(0)).unwrap();
        std::fs::write(d.join("elsewhere"), "build=x\n").unwrap();
        std::os::unix::fs::symlink(d.join("elsewhere"), e.path(0)).unwrap();
        assert_eq!(e.newest(), None);
        assert_eq!(e.arrived("x"), None);
    }

    #[test]
    fn a_cut_never_splits_a_character() {
        assert_eq!(tail("aä", 1), "");
        assert_eq!(tail("aä", 2), "ä");
        assert_eq!(tail("aä", 3), "aä");
        assert_eq!(cut("aä", 2), "a");
        let doc = Doc { head: vec![], tail: "ä".repeat(FILE_MAX) };
        assert!(doc.render().len() <= FILE_MAX);
    }

    // Break it catches: a new start that overwrites the one before (the evidence of a reset is gone when the next
    // start is tried), a rotation that grows past `KEEP` files, or a leftover temporary file
    #[test]
    fn three_starts_are_kept_and_the_oldest_goes() {
        let d = dir("rotate");
        let e = ev(&d);
        for n in 1..=5 {
            assert_eq!(e.begin(&attempt(&format!("build{}", n), n, 0, 0)), None);
            assert_eq!(e.mark(&[format!("jump=n{}", n)], Some(&"o".repeat(FILE_MAX * 2))), None);
        }
        assert_eq!(files(&d), ["kexec-evidence.0", "kexec-evidence.1", "kexec-evidence.2"]);
        let build =
            |n: usize| Doc::parse(&std::fs::read_to_string(e.path(n)).unwrap()).field("build").unwrap().to_string();
        assert_eq!((build(0), build(1), build(2)), ("build5".into(), "build4".into(), "build3".into()));
        let total: u64 = files(&d).iter().map(|f| std::fs::metadata(d.join(f)).unwrap().len()).sum();
        assert!(total <= (KEEP * FILE_MAX) as u64, "{}", total);
    }

    // Break it catches: evidence written when /oos is not the data partition (the directory is the initramfs' RAM, a
    // file that looks kept and is gone at the next start), or a directory made up for it
    #[test]
    fn nothing_is_written_without_the_data_partition() {
        let d = dir("mounted");
        let state = d.join("update/state");
        std::fs::create_dir_all(d.join("update")).unwrap();
        let other = format!("rootfs / rootfs rw 0 0\n/dev/mmcblk0p1 {}x ext4 rw 0 0\n", d.display());
        assert!(Evidence::allowed_at(&d, &state, &other).is_none());
        assert!(Evidence::allowed_at(&d, &state, "").is_none());
        let mounted = format!("{}/dev/mmcblk0p1 {} ext4 rw 0 0\n", other, d.display());
        let e = Evidence::allowed_at(&d, &state, &mounted).unwrap();
        assert_eq!(e.begin(&attempt("b", 1, 2, 3)), None);
        assert_eq!(files(&d.join("update")), ["kexec-evidence.0"]);
        // the real /oos on a host: not mounted, nothing to write to
        assert!(Evidence::allowed(Path::new("/oos/update/state"), "rootfs / rootfs rw 0 0\n").is_none());
        // no directory: not created
        assert!(Evidence::allowed_at(&d, &d.join("none/state"), &mounted).is_none());
        assert!(!d.join("none").exists());
    }

    // Break it catches: a failed write that panics or is returned as the start's failure, so the evidence would stop
    // the jump it is only there to explain
    #[test]
    fn a_failed_write_is_a_report_and_never_stops_anything() {
        let d = dir("failing");
        let e = ev(&d);
        std::fs::remove_dir_all(&d).unwrap();
        assert!(e.begin(&attempt("b", 1, 2, 3)).is_some_and(|m| m.starts_with("kexec evidence: ")));
        assert!(e.mark(&["jump=x".into()], Some("out")).is_some());
        assert_eq!(e.arrived("x"), None, "no file, no answer to write");
        std::fs::create_dir_all(&d).unwrap();
        // a directory where the file belongs: the write fails, the report says so
        std::fs::create_dir(e.path(0)).unwrap();
        assert!(e.mark(&["jump=x".into()], None).is_some());
    }

    #[test]
    fn the_new_kernel_answers_once_and_only_a_jump() {
        let d = dir("arrived");
        let e = ev(&d);
        assert_eq!(e.begin(&attempt("b", 1, 2, 3)), None);
        assert_eq!(e.arrived("up=3.0"), None);
        assert!(!e.newest().unwrap().contains("arrived="), "no jump marker, no answer");
        assert_eq!(e.mark(&[format!("jump={}", stamp())], None), None);
        assert_eq!(e.arrived("first"), None);
        assert_eq!(e.arrived("second"), None);
        let t = e.newest().unwrap();
        assert!(t.contains("arrived=first\n") && !t.contains("second"), "{}", t);
    }

    #[test]
    fn the_status_line_tells_what_happened() {
        let head = |lines: &[&str]| {
            let mut v = attempt("1a2b3c4d", 10, 20, 3);
            v.extend(lines.iter().map(|l| l.to_string()));
            Doc { head: v, tail: "out\n".into() }.render()
        };
        let load_failed = head(&["load=failed: kexec -l: no memory"]);
        let loaded = head(&["load=ok", "tool=-c -i -d --mem-min=0x40000000"]);
        let jumped = head(&["load=ok", "jump=unix=0 up=311.2 boot=aaaa1111", "watchdog=handed over (kicker paused)"]);
        let arrived = head(&["jump=unix=0 up=311.2 boot=aaaa1111", "arrived=unix=0 up=14.9 boot=bbbb2222"]);
        assert_eq!(outcome_of(&load_failed, "aaaa1111"), Outcome::LoadFailed);
        assert_eq!(outcome_of(&loaded, "aaaa1111"), Outcome::NoJump);
        assert_eq!(outcome_of(&jumped, "aaaa1111"), Outcome::NotTaken);
        assert_eq!(outcome_of(&jumped, "cccc3333"), Outcome::Silent);
        assert_eq!(outcome_of(&arrived, "bbbb2222"), Outcome::Arrived);
        let l = describe(&jumped, "cccc3333");
        assert!(l.contains("reset or hang") && l.contains("build 1a2b3c4d") && l.contains("payload 33 bytes"), "{}", l);
        assert!(l.contains("watchdog handed over"), "{}", l);
        assert_eq!(describe(&loaded, "x"), describe(&loaded, "y"));
        for t in [&load_failed, &loaded, &jumped, &arrived] {
            assert!(brief(t, "cccc3333").chars().count() <= 43);
        }
    }

    #[test]
    fn the_tool_flags_leave_out_paths_and_the_command_line() {
        let a: Vec<String> =
            ["-c", "-i", "-d", "--mem-min=0x40000000", "-l", "/tmp/oos-kexec/Image", "--command-line=a=b"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        assert_eq!(tool_flags(&a), "tool=-c -i -d --mem-min=0x40000000 -l");
        assert_eq!(watchdog_text(true, true), "watchdog=handed over (kicker paused, the updater pings)");
        assert_eq!(watchdog_text(false, true), "watchdog=no kicker running");
    }
}
