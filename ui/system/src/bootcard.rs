// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The boot card's bus timing as System > System info and `:SYSTem:CARD?` show it (docs/boot.md, "The boot card's bus
//! timing"): the SD host on the board's card controller (`Target::card_controller`), its `ios` file in debugfs, else
//! the kernel log, and its device tree node. The texts are parsed by `oos_hal::bootcard`. The kernel log is read once,
//! on a helper thread that `start` begins, so the frame loop never waits for `dmesg`; a failed read is tried again on a
//! new helper thread at the next ask, at most once per `RETRY` (10 s). The helper moves itself to the slower cores
//! first, because a retry is started from the frame loop or the SCPI thread and would otherwise inherit their place on
//! the A72. On a computer there is no such host: everything is unknown and no command runs.

use oos_hal::bootcard::{self, Report, Source};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const HOSTS: &str = "/sys/class/mmc_host";
const DEBUGFS: &str = "/sys/kernel/debug";
/// the card lines of the kernel log that are kept, the newest
const KEPT: usize = 64;
/// the least time from a failed read of the kernel log to the next one: the page asks once a second, and SCPI as often
/// as a client sends the query
const RETRY: Duration = Duration::from_secs(10);

/// Starts reading the kernel log's card lines on a helper thread, when the board's card host is there (the scope;
/// not a computer). `oos-ui` calls it at its start, so the lines are there before the page or the query asks.
pub fn start() {
    if host(Path::new(HOSTS), oos_hal::target::ACTIVE.card_controller).is_some() {
        let _ = kernel_log();
    }
}

/// The boot card now. The `ios` file is read on every call, and only when debugfs is already mounted (the file is
/// there): nothing is mounted. Otherwise the kernel log's card lines answer, as the helper thread read them.
pub fn report() -> Report {
    read(Path::new(HOSTS), Path::new(DEBUGFS), oos_hal::target::ACTIVE.card_controller, kernel_log)
}

/// The kernel log's card lines as far as they are read.
#[derive(Clone, Debug, PartialEq)]
enum KernelLog {
    /// the first read has not ended yet
    Pending,
    /// the last read failed; another one may be under way
    Unreadable,
    Lines(String),
}

#[derive(Debug)]
enum State {
    Unread,
    Reading {
        failed: bool,
    },
    /// the last read failed then
    Failed(Instant),
    Read(String),
}

/// The kernel log's card lines, read once with a helper thread; only a read that succeeded is kept, a failed one is
/// tried again at the next ask once `RETRY` has passed since it ended.
struct LogCache(Mutex<State>);

impl LogCache {
    const fn new() -> Self {
        Self(Mutex::new(State::Unread))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lines once read; otherwise hands `run` (a thread) a job that reads them with `read`, unless one is under
    /// way or the last one failed less than `RETRY` before `now`, and answers without waiting for it.
    fn get(
        &'static self,
        now: Instant,
        run: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
        read: fn() -> Option<String>,
    ) -> KernelLog {
        let waiting = |failed| if failed { KernelLog::Unreadable } else { KernelLog::Pending };
        let mut s = self.lock();
        let failed = match &*s {
            State::Read(lines) => return KernelLog::Lines(lines.clone()),
            State::Reading { failed } => return waiting(*failed),
            State::Failed(at) if now.saturating_duration_since(*at) < RETRY => return KernelLog::Unreadable,
            State::Unread => false,
            State::Failed(_) => true,
        };
        *s = State::Reading { failed };
        drop(s);
        if run(Box::new(move || self.set(read(), Instant::now()))).is_err() {
            self.set(None, now);
        }
        waiting(failed)
    }

    /// The end of a read at `at`: its lines, or None when it failed.
    fn set(&self, lines: Option<String>, at: Instant) {
        *self.lock() = lines.map_or(State::Failed(at), State::Read);
    }
}

fn kernel_log() -> KernelLog {
    static LOG: LogCache = LogCache::new();
    LOG.get(
        Instant::now(),
        |job| std::thread::Builder::new().name("bootcard-log".into()).spawn(job).map(drop),
        || {
            // a thread starts on its starter's cores: a retry, started by the frame loop or the SCPI thread, would run
            // on the A72 they keep for themselves (docs/architecture.md), and `dmesg` with it
            crate::placement::to_little_cores();
            card_lines(&mut Command::new("dmesg"))
        },
    )
}

/// The card lines (`bootcard::log_card_line`) of what `cmd` writes, the newest `KEPT`; None when it fails. Read as a
/// stream, so only those lines are held.
fn card_lines(cmd: &mut Command) -> Option<String> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let kept = child.stdout.take().map(|out| keep_card_lines(BufReader::new(out)));
    // A read that broke off is a failure, whatever `dmesg` answers: the lines read so far may lack the newest card
    // event, and kept as a success they would stand for the rest of the run. Its exit status cannot tell: `dmesg` may
    // have written all of the log into the pipe and ended well before the read broke off, and a `dmesg` ended by
    // SIGPIPE (the read stopped, the pipe closed) or by another signal is no success either. So the read must end at
    // the end of the stream and the program with success; anything else is tried again.
    let kept = match kept {
        Some(Ok(lines)) => Some(lines),
        Some(Err(_)) => {
            let _ = child.kill();
            None
        }
        None => None,
    };
    let ended = child.wait().ok()?.success();
    kept.filter(|_| ended)
}

/// The card lines of `r`, the newest `KEPT`, joined; an error when the read breaks off before the end of the stream.
/// A line that is not UTF-8 is read, not an error.
fn keep_card_lines(r: impl BufRead) -> std::io::Result<String> {
    let mut kept = VecDeque::with_capacity(KEPT);
    for line in r.split(b'\n') {
        let line = line?;
        let line = String::from_utf8_lossy(&line);
        if bootcard::log_card_line(&line) {
            if kept.len() == KEPT {
                kept.pop_front();
            }
            kept.push_back(line.into_owned());
        }
    }
    Ok(Vec::from(kept).join("\n"))
}

/// The host whose device is on `controller` (`.../fe320000.mmc/mmc_host/mmc0`): its name and its entry in `hosts`.
fn host(hosts: &Path, controller: &str) -> Option<(String, PathBuf)> {
    std::fs::read_dir(hosts).ok()?.flatten().find_map(|e| {
        let on = oos_hal::target::on_card_controller(&std::fs::canonicalize(e.path()).ok()?, controller);
        on.then(|| (e.file_name().to_string_lossy().into_owned(), e.path()))
    })
}

fn read(hosts: &Path, debugfs: &Path, controller: &str, log: impl FnOnce() -> KernelLog) -> Report {
    let Some((name, entry)) = host(hosts, controller) else { return Report::UNKNOWN };
    let node = entry.join("device/of_node");
    let max = node.is_dir().then(|| bootcard::dt_max(|p| node.join(p).exists()));
    // `ios` is the state now: once it can be read it answers, also with the card off or a timing it does not name,
    // never the log's older card. Without a mounted debugfs the file is not there and the read fails: the kernel log
    // answers
    if let Ok(ios) = std::fs::read_to_string(debugfs.join(&name).join("ios")) {
        return bootcard::from_ios(&ios, max);
    }
    match log() {
        KernelLog::Lines(lines) => bootcard::from_log(&lines, &name, max),
        KernelLog::Pending => Report { max, source: Source::Pending, ..Report::UNKNOWN },
        KernelLog::Unreadable => Report { max, ..Report::UNKNOWN },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: &str = "clock:\t\t50000000 Hz\npower mode:\t2 (on)\n";

    // Break it catches: the eMMC host taken for the card's, the log read although `ios` could be read (also when it
    // names no timing, shows the card off or being identified), the log not asked when debugfs is not mounted (no
    // `ios` file), a log still being read or unreadable answered alike
    #[test]
    fn the_card_host_is_found_and_read() {
        let root = crate::testkit::Scratch::new("bootcard");
        let dev = |c: &str| root.join(format!("platform/{c}/mmc_host"));
        let (hosts, debugfs) = (root.join("mmc_host"), root.join("debug"));
        for (n, c) in [("mmc0", "fe320000.mmc"), ("mmc1", "fe330000.mmc")] {
            std::fs::create_dir_all(dev(c).join(n)).unwrap();
            std::fs::create_dir_all(&hosts).unwrap();
            std::os::unix::fs::symlink(dev(c).join(n), hosts.join(n)).unwrap();
            std::os::unix::fs::symlink(root.join(format!("platform/{c}")), dev(c).join(n).join("device")).unwrap();
            std::fs::create_dir_all(root.join(format!("platform/{c}/of_node"))).unwrap();
        }
        std::fs::write(root.join("platform/fe320000.mmc/of_node/cap-sd-highspeed"), "").unwrap();
        std::fs::create_dir_all(debugfs.join("mmc0")).unwrap();
        let ios = |text: String| {
            std::fs::write(debugfs.join("mmc0/ios"), text).unwrap();
            read(&hosts, &debugfs, "fe320000", || panic!("log read")).answer()
        };
        assert_eq!(ios(format!("{ON}timing spec:\t2 (sd high-speed)\n")), "HS,50000000,HS,IOS");
        // a timing `ios` does not name is unknown, the log is not asked
        assert_eq!(ios(format!("{ON}timing spec:\t13 (new)\n")), "UNKN,50000000,HS,IOS");
        // a powered-off card: no timing, not the log's
        assert_eq!(ios("clock:\t\t0 Hz\npower mode:\t0 (off)\ntiming spec:\t0 (legacy)\n".into()), "UNKN,0,HS,OFF");
        // a powered card at default speed
        assert_eq!(
            ios("clock:\t\t25000000 Hz\npower mode:\t2 (on)\ntiming spec:\t0 (legacy)\n".into()),
            "DS,25000000,HS,IOS"
        );
        // the card being identified: no timing yet, the log not asked either
        assert_eq!(
            ios("clock:\t\t400000 Hz\npower mode:\t2 (on)\ntiming spec:\t0 (legacy)\n".into()),
            "UNKN,400000,HS,PENDING"
        );
        // debugfs not mounted: its mount point is empty
        std::fs::remove_dir_all(&debugfs).unwrap();
        std::fs::create_dir_all(&debugfs).unwrap();
        let log = |lines: &str| {
            let lines = KernelLog::Lines(lines.into());
            read(&hosts, &debugfs, "fe320000", || lines).answer()
        };
        assert_eq!(
            log("mmc1: new HS200 MMC card at address 0001\nmmc0: new high speed SDHC card at address 1"),
            "HS,0,HS,LOG"
        );
        assert_eq!(log("mmc0: new high speed SDHC card at address 1\nmmc0: card 0001 removed"), "UNKN,0,HS,REMOVED");
        assert_eq!(log("mmc0: new ultra high speed SDR104 SDHC card at address 1"), "UNKN,0,HS,CONFLICT");
        assert_eq!(log(""), "UNKN,0,HS,NONE");
        assert_eq!(read(&hosts, &debugfs, "fe320000", || KernelLog::Pending).answer(), "UNKN,0,HS,PENDING");
        assert_eq!(read(&hosts, &debugfs, "fe320000", || KernelLog::Unreadable).answer(), "UNKN,0,HS,NONE");
        assert_eq!(read(&hosts, &debugfs, "fe32", || panic!("log read")), Report::UNKNOWN);
    }

    // Break it catches: a failed read kept for good, a successful one read again, the read run on the caller's
    // thread when the job was handed over
    #[test]
    fn only_a_successful_read_of_the_log_is_kept() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static CACHE: LogCache = LogCache::new();
        static READS: AtomicUsize = AtomicUsize::new(0);
        fn read() -> Option<String> {
            (READS.fetch_add(1, SeqCst) > 0).then(|| "mmc0: card 0001 removed".into())
        }
        let now = |job: Box<dyn FnOnce() + Send>| {
            job();
            Ok(())
        };
        // past the backoff, whatever time the failed read ended at
        let later = || Instant::now() + RETRY;
        // the first read fails, the second succeeds and is kept; a job not run leaves the read under way
        assert_eq!(CACHE.get(later(), now, read), KernelLog::Pending);
        assert_eq!(CACHE.get(later(), now, read), KernelLog::Unreadable);
        let lines = KernelLog::Lines("mmc0: card 0001 removed".into());
        assert_eq!(CACHE.get(later(), |_| panic!("read again"), read), lines);
        assert_eq!(READS.load(SeqCst), 2);
        static LATER: LogCache = LogCache::new();
        assert_eq!(LATER.get(later(), |_| Ok(()), read), KernelLog::Pending);
        assert_eq!(LATER.get(later(), |_| panic!("a second read"), read), KernelLog::Pending);
        static NO_THREAD: LogCache = LogCache::new();
        assert_eq!(NO_THREAD.get(later(), |_| Err(std::io::Error::other("no thread")), read), KernelLog::Pending);
        assert_eq!(NO_THREAD.get(later() + RETRY, |_| Ok(()), read), KernelLog::Unreadable);
    }

    // Break it catches: a failed read tried again at every ask (the page asks once a second, SCPI without limit), a
    // retry never made after the wait, a thread that could not start retried at once
    #[test]
    fn a_failed_read_is_tried_again_at_most_once_per_retry_time() {
        static CACHE: LogCache = LogCache::new();
        let t0 = Instant::now();
        let fail = |job: Box<dyn FnOnce() + Send>| {
            job();
            Ok(())
        };
        assert_eq!(CACHE.get(t0, fail, || None), KernelLog::Pending);
        // the read ended at about t0: asks within `RETRY` start nothing
        let ended = match &*CACHE.lock() {
            State::Failed(at) => *at,
            s => panic!("{s:?}"),
        };
        for after in [Duration::ZERO, Duration::from_secs(1), RETRY - Duration::from_millis(1)] {
            assert_eq!(CACHE.get(ended + after, |_| panic!("retried after {after:?}"), || None), KernelLog::Unreadable);
        }
        // a clock that went back counts as no time passed
        assert_eq!(CACHE.get(t0, |_| panic!("retried"), || None), KernelLog::Unreadable);
        let mut started = 0;
        let count = |_| {
            started += 1;
            Ok(())
        };
        assert_eq!(CACHE.get(ended + RETRY, count, || None), KernelLog::Unreadable);
        assert_eq!(started, 1);
        // a thread that cannot start counts as a failed read at that ask
        static NO_THREAD: LogCache = LogCache::new();
        let no = |_: Box<dyn FnOnce() + Send>| Err(std::io::Error::other("no thread"));
        assert_eq!(NO_THREAD.get(t0, no, || None), KernelLog::Pending);
        assert_eq!(NO_THREAD.get(t0 + RETRY / 2, |_| panic!("retried"), || None), KernelLog::Unreadable);
        assert_eq!(NO_THREAD.get(t0 + RETRY, no, || None), KernelLog::Unreadable);
    }

    // Break it catches: a read error taken for the end of the stream, so a partial read is kept as a successful one;
    // a line that is not UTF-8 taken for an error
    #[test]
    fn a_read_that_breaks_off_is_a_failure() {
        /// Gives `data`, then fails the next read.
        struct BreaksOff<'a>(&'a [u8]);
        impl std::io::Read for BreaksOff<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.0.is_empty() {
                    return Err(std::io::Error::other("pipe broke"));
                }
                let n = buf.len().min(self.0.len());
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let data = b"mmc0: new high speed SDHC card at address 0001\n";
        assert!(keep_card_lines(BufReader::new(BreaksOff(data))).is_err());
        assert!(keep_card_lines(BufReader::with_capacity(4, BreaksOff(data))).is_err());
        assert_eq!(keep_card_lines(&data[..]).unwrap(), "mmc0: new high speed SDHC card at address 0001");
        assert_eq!(keep_card_lines(&b"\xff\xfe\nmmc0: card 1 removed"[..]).unwrap(), "mmc0: card 1 removed");
        // a `dmesg` ended by SIGPIPE or another signal is no success, whatever it wrote
        let sh = |script: &str| card_lines(Command::new("sh").args(["-c", script]));
        assert_eq!(sh("echo 'mmc0: card 1 removed'; kill -PIPE $$"), None);
    }

    // Break it catches: other lines kept, the oldest card lines kept instead of the newest, a failing command's output
    // taken
    #[test]
    fn the_log_keeps_the_newest_card_lines() {
        let sh = |script: &str| card_lines(Command::new("sh").args(["-c", script]));
        assert_eq!(
            sh("printf 'mmc0: tuning\\nmmc0: new high speed SDHC card at address 0001\\n'").as_deref(),
            Some("mmc0: new high speed SDHC card at address 0001")
        );
        let many = sh("i=0; while [ $i -lt 100 ]; do echo \"mmc0: card $i removed\"; i=$((i+1)); done").unwrap();
        assert_eq!(many.lines().count(), KEPT);
        assert!(many.starts_with("mmc0: card 36 removed") && many.ends_with("mmc0: card 99 removed"));
        assert_eq!(sh("echo 'mmc0: card 1 removed'; exit 1"), None);
    }
}
