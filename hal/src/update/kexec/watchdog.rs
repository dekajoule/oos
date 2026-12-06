// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The hardware watchdog across a kexec start (docs/update.md, "Kexec payload and watchdog margin"). With
//! `boot.watchdog = on` the kicker `oos-watchdog` (rootfs/initramfs/bin) pings `/dev/watchdog` every 5 s; across the
//! jump nothing pings until the next kernel's driver takes the counter over, so the age of the last ping counts
//! against the margin, and 5 s do not fit (`budget.rs`). The updater therefore takes the device from the kicker before
//! it stops anything (`take`: SIGUSR1, the kicker answers with `PAUSED` once the device is free), pings it after each
//! long step and last of all right before the jump (`run`: a failed ping ends the start there), and on any return
//! gives it back (`give_back`: closed without the magic close, so the counter keeps running, then SIGUSR2). Without a
//! running kicker (the key off) nothing happens. SIGUSR2 goes only to the kicker that was asked: its pid must still
//! name `oos-watchdog` with the start time read at `take`, so a pid used again by another process after the kicker
//! died is never signalled.

use std::cell::RefCell;
use std::io::Write;
use std::time::Duration;

/// The watchdog device.
pub const DEVICE: &str = "/dev/watchdog";
/// The kicker's pid, written by it at its start.
pub const PID_FILE: &str = "/tmp/oos-watchdog.pid";
/// Written by the kicker once it released the device after SIGUSR1.
pub const PAUSED: &str = "/tmp/oos-watchdog.paused";
/// The kicker's process name.
pub const KICKER: &str = "oos-watchdog";
/// Checks of `PAUSED`, `POLL` apart, before the handoff is given up (the kicker answers at once).
pub const POLLS: u32 = 60;
/// The time between two checks of `PAUSED`.
pub const POLL: Duration = Duration::from_millis(50);

/// One process: its pid and its start time (clock ticks after boot, `/proc/<pid>/stat` field 22).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub start: u64,
}

/// What the handoff needs of the system: `System` on the unit, a fake on the host.
pub trait Host {
    type Device: Write;
    /// The running kicker, None when none runs.
    fn kicker(&self) -> Option<Process>;
    /// `p` still runs as the kicker: its pid has the kicker's name and the same start time.
    fn is_kicker(&self, p: Process) -> bool;
    fn signal(&self, pid: u32, sig: i32);
    /// The kicker said the device is free; `clear` forgets an earlier answer.
    fn paused(&self) -> bool;
    fn clear(&self);
    fn sleep(&self);
    fn open(&self) -> std::io::Result<Self::Device>;
}

/// The device, held by the updater from `take` to the jump or `give_back`.
pub struct Handoff<H: Host> {
    host: H,
    kicker: Process,
    device: RefCell<Option<H::Device>>,
}

/// SIGUSR2 to the kicker, when it is still the one that was asked; a kicker gone is left alone (rcS does not start
/// another, so then nothing pings the device: the watchdog resets the scope, docs/update.md).
fn resume<H: Host>(host: &H, kicker: Process) {
    if host.is_kicker(kicker) {
        host.signal(kicker.pid, libc::SIGUSR2);
    }
}

/// Takes the device from the kicker and pings it once. Ok(None): no kicker runs, nothing to take. An Err leaves the
/// kicker running (it was told to resume).
pub fn take<H: Host>(host: H) -> Result<Option<Handoff<H>>, String> {
    let Some(kicker) = host.kicker() else { return Ok(None) };
    host.clear();
    host.signal(kicker.pid, libc::SIGUSR1);
    let mut n = 0;
    while !host.paused() {
        if n == POLLS {
            resume(&host, kicker);
            return Err(format!("watchdog: {} (pid {}) did not release {}", KICKER, kicker.pid, DEVICE));
        }
        host.sleep();
        n += 1;
    }
    let device = match host.open() {
        Ok(d) => d,
        Err(e) => {
            resume(&host, kicker);
            return Err(format!("watchdog: {}: {}", DEVICE, e));
        }
    };
    let h = Handoff { host, kicker, device: RefCell::new(Some(device)) };
    h.ping().inspect_err(|_| h.give_back())?;
    Ok(Some(h))
}

impl<H: Host> Handoff<H> {
    /// One ping (any byte but the magic `V`).
    pub fn ping(&self) -> Result<(), String> {
        match self.device.borrow_mut().as_mut() {
            Some(d) => d.write_all(&[0]).and_then(|_| d.flush()).map_err(|e| format!("watchdog: ping: {}", e)),
            None => Err("watchdog: given back".to_string()),
        }
    }

    /// Closes the device without the magic close (the counter goes on from the last ping) and lets the kicker take
    /// it again at once. A second call does nothing.
    pub fn give_back(&self) {
        if self.device.borrow_mut().take().is_some() {
            resume(&self.host, self.kicker);
        }
    }
}

/// The steps of a kexec start between the handoff and the jump, in the order of the checkpoints (docs/update.md):
/// `oos-update`'s `Start` on the unit, a fake on the host.
pub trait Steps {
    /// The watcher, oos-ui and its loop, the network links and the display stopped (checkpoint 2).
    fn stop(&mut self);
    /// The FPGA link down (checkpoint 3): Ok(true) when the board took it down, Ok(false) without a board script.
    fn board(&mut self) -> Result<bool, String>;
    /// The data partition closed (checkpoint 4 follows inside `jump`).
    fn close(&mut self);
    /// The jump (`kexec::start`), `last` the last ping right before it; returns only on failure.
    fn jump(&mut self, last: impl FnOnce() -> Result<(), String>) -> String;
}

/// Why a kexec start did not jump, which names its way back; the device is given back in every case.
#[derive(Debug, PartialEq)]
pub enum Back {
    /// The handoff or its first ping failed, nothing was stopped: the start is refused.
    Refused(String),
    /// `Steps::board` failed: the FPGA link may be half down, the scope restarts warm.
    Board(String),
    /// A later checkpoint ping or the jump failed with the system stopped: the failed start's path. `released`: the
    /// FPGA link is down (the scope restarts warm), else what was stopped is brought back.
    Failed { why: String, released: bool },
}

/// A kexec start's steps with the watchdog taken from its kicker before the first one: a ping after each step and
/// the last right before the jump. A failed ping ends the start there; nothing after it runs.
pub fn run<H: Host, S: Steps>(host: H, steps: &mut S) -> Back {
    let wd = match take(host) {
        Ok(wd) => wd,
        Err(e) => return Back::Refused(e),
    };
    let ping = || wd.as_ref().map_or(Ok(()), |w| w.ping());
    let back = checkpoints(steps, ping);
    if let Some(w) = &wd {
        w.give_back();
    }
    back
}

fn checkpoints<S: Steps>(steps: &mut S, ping: impl Fn() -> Result<(), String>) -> Back {
    steps.stop();
    if let Err(why) = ping() {
        return Back::Failed { why, released: false };
    }
    let released = match steps.board() {
        Ok(released) => released,
        Err(why) => return Back::Board(why),
    };
    if let Err(why) = ping() {
        return Back::Failed { why, released };
    }
    steps.close();
    Back::Failed { why: steps.jump(ping), released }
}

/// The unit's files and devices; `signal` is the caller's (`kill`).
pub struct System {
    pub signal: fn(u32, i32),
}

impl Host for System {
    type Device = std::fs::File;
    fn kicker(&self) -> Option<Process> {
        let pid = std::fs::read_to_string(PID_FILE).ok()?.trim().parse().ok()?;
        let p = Process { pid, start: crate::procs::start_time(pid)? };
        self.is_kicker(p).then_some(p)
    }
    fn is_kicker(&self, p: Process) -> bool {
        crate::procs::comm_is(p.pid, KICKER) && crate::procs::start_time(p.pid) == Some(p.start)
    }
    fn signal(&self, pid: u32, sig: i32) {
        (self.signal)(pid, sig)
    }
    fn paused(&self) -> bool {
        std::path::Path::new(PAUSED).exists()
    }
    fn clear(&self) {
        let _ = std::fs::remove_file(PAUSED);
    }
    fn sleep(&self) {
        std::thread::sleep(POLL)
    }
    fn open(&self) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new().write(true).open(DEVICE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// A kicker that answers after `answer_after` polls (None: never) and is gone once `gone` is set (its pid used
    /// again by another process), and a device that fails at `open` or after `pings_ok` pings. Every step goes into
    /// `log`.
    #[derive(Clone, Default)]
    struct Fake {
        kicker: Option<u32>,
        gone: Rc<Cell<bool>>,
        answer_after: Option<u32>,
        open_fails: bool,
        pings_ok: Option<usize>,
        polls: Rc<Cell<u32>>,
        log: Rc<RefCell<Vec<String>>>,
    }

    struct Dev(Fake);

    impl Write for Dev {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            let mut log = self.0.log.borrow_mut();
            let n = log.iter().filter(|l| l.starts_with("ping")).count();
            if self.0.pings_ok.is_some_and(|ok| n >= ok) {
                return Err(std::io::Error::other("write failed"));
            }
            log.push(format!("ping {:?}", b));
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Drop for Dev {
        fn drop(&mut self) {
            self.0.log.borrow_mut().push("close".into());
        }
    }

    impl Host for Fake {
        type Device = Dev;
        fn kicker(&self) -> Option<Process> {
            Some(Process { pid: self.kicker?, start: 1000 })
        }
        fn is_kicker(&self, p: Process) -> bool {
            Some(p) == self.kicker().filter(|_| !self.gone.get())
        }
        fn signal(&self, pid: u32, sig: i32) {
            let s = match sig {
                libc::SIGUSR1 => "USR1",
                libc::SIGUSR2 => "USR2",
                _ => "other",
            };
            self.log.borrow_mut().push(format!("{} {}", s, pid));
        }
        fn paused(&self) -> bool {
            self.answer_after.is_some_and(|n| self.polls.get() >= n)
        }
        fn clear(&self) {
            self.log.borrow_mut().push("clear".into());
        }
        fn sleep(&self) {
            self.polls.set(self.polls.get() + 1);
        }
        fn open(&self) -> std::io::Result<Dev> {
            if self.open_fails {
                return Err(std::io::Error::other("busy"));
            }
            self.log.borrow_mut().push("open".into());
            Ok(Dev(self.clone()))
        }
    }

    fn log(f: &Fake) -> Vec<String> {
        f.log.borrow().clone()
    }

    /// A kexec start's steps into the kicker's log; `jump` does what `kexec::jump` does after the sync: the last
    /// ping, then the jump, which returns.
    struct Run {
        log: Rc<RefCell<Vec<String>>>,
        board: Result<bool, String>,
    }

    impl Steps for Run {
        fn stop(&mut self) {
            self.log.borrow_mut().push("stop".into());
        }
        fn board(&mut self) -> Result<bool, String> {
            self.log.borrow_mut().push("board".into());
            self.board.clone()
        }
        fn close(&mut self) {
            self.log.borrow_mut().push("data close".into());
        }
        fn jump(&mut self, last: impl FnOnce() -> Result<(), String>) -> String {
            match last() {
                Ok(()) => {
                    self.log.borrow_mut().push("jump".into());
                    "returned".into()
                }
                Err(e) => e,
            }
        }
    }

    fn run_with(pings_ok: Option<usize>, board: Result<bool, String>) -> (Back, Vec<String>) {
        let f = Fake { kicker: Some(7), answer_after: Some(0), pings_ok, ..Fake::default() };
        let back = run(f.clone(), &mut Run { log: f.log.clone(), board });
        (back, log(&f))
    }

    // Break it catches: a checkpoint ping whose failure is ignored, so the start goes on stopping the system (or
    // jumps) with nothing pinging the watchdog, or a failed ping that takes the wrong way back: before anything was
    // stopped the start is refused, with the system stopped it takes the failed start's path (docs/update.md)
    #[test]
    fn a_failed_checkpoint_ping_ends_the_start_there_and_gives_the_device_back() {
        let (back, l) = run_with(Some(0), Ok(true));
        assert!(matches!(back, Back::Refused(ref e) if e.contains("ping")), "{:?}", back);
        assert_eq!(l, ["clear", "USR1 7", "open", "close", "USR2 7"]);
        let (back, l) = run_with(Some(1), Ok(true));
        assert!(matches!(back, Back::Failed { ref why, released: false } if why.contains("ping")), "{:?}", back);
        assert_eq!(l, ["clear", "USR1 7", "open", "ping [0]", "stop", "close", "USR2 7"]);
        for released in [true, false] {
            let (back, l) = run_with(Some(2), Ok(released));
            assert!(matches!(back, Back::Failed { ref why, released: r } if why.contains("ping") && r == released));
            assert_eq!(l, ["clear", "USR1 7", "open", "ping [0]", "stop", "ping [0]", "board", "close", "USR2 7"]);
        }
        let (back, l) = run_with(Some(3), Ok(true));
        assert!(matches!(back, Back::Failed { ref why, released: true } if why.contains("ping")), "{:?}", back);
        assert!(!l.contains(&"jump".to_string()), "{:?}", l);
        assert_eq!(l[l.len() - 2..], ["close", "USR2 7"]);
    }

    // Break it catches: steps out of the checkpoints' order, a ping missing between two of them, a device kept after
    // the start returned, or a board that could not stop the FPGA link taken for a failed jump
    #[test]
    fn every_step_is_followed_by_a_ping_and_the_device_goes_back_on_any_return() {
        let (back, l) = run_with(None, Ok(true));
        assert_eq!(back, Back::Failed { why: "returned".into(), released: true });
        let p = "ping [0]";
        let want = ["clear", "USR1 7", "open", p, "stop", p, "board", p, "data close", p, "jump", "close", "USR2 7"];
        assert_eq!(l, want);
        let (back, l) = run_with(None, Err("busy".into()));
        assert_eq!(back, Back::Board("busy".into()));
        assert_eq!(l[l.len() - 3..], ["board", "close", "USR2 7"]);
        // the key off: the same steps, no device
        let log = Rc::new(RefCell::new(Vec::new()));
        let back = run(Fake::default(), &mut Run { log: log.clone(), board: Ok(false) });
        assert_eq!(back, Back::Failed { why: "returned".into(), released: false });
        assert_eq!(*log.borrow(), ["stop", "board", "data close", "jump"]);
    }

    // Break it catches: a handoff that opens the device while the kicker may still hold it, or one that does anything
    // with the key off
    #[test]
    fn no_kicker_nothing_happens() {
        let f = Fake::default();
        assert!(take(f.clone()).unwrap().is_none());
        assert!(log(&f).is_empty());
    }

    #[test]
    fn the_device_is_opened_only_after_the_kicker_released_it_and_pinged_at_once() {
        let f = Fake { kicker: Some(42), answer_after: Some(3), ..Fake::default() };
        let h = take(f.clone()).unwrap().unwrap();
        assert_eq!(log(&f), ["clear", "USR1 42", "open", "ping [0]"]);
        assert_eq!(f.polls.get(), 3);
        h.ping().unwrap();
        h.give_back();
        h.give_back();
        assert!(h.ping().is_err(), "no ping after the device went back");
        assert_eq!(log(&f)[4..], ["ping [0]", "close", "USR2 42"]);
    }

    // Break it catches: a SIGUSR2 to a pid the kicker no longer has (it died while the device was away, and the pid
    // went to another process, which the signal would end) when the device is given back or a handoff fails
    #[test]
    fn a_kicker_gone_is_not_signalled() {
        let f = Fake { kicker: Some(42), answer_after: Some(0), ..Fake::default() };
        let h = take(f.clone()).unwrap().unwrap();
        f.gone.set(true);
        h.give_back();
        assert_eq!(log(&f), ["clear", "USR1 42", "open", "ping [0]", "close"]);
        let f = Fake { kicker: Some(7), ..Fake::default() };
        f.gone.set(true);
        assert!(take(f.clone()).is_err());
        assert_eq!(log(&f), ["clear", "USR1 7"]);
        let f = Fake { kicker: Some(7), ..Fake::default() };
        assert!(f.is_kicker(Process { pid: 7, start: 1000 }));
        assert!(!f.is_kicker(Process { pid: 7, start: 999 }), "another start time is another process");
    }

    // Break it catches: an unbounded wait for a kicker that never answers, or a failed handoff that leaves the kicker
    // paused (nothing would ping the watchdog any more)
    #[test]
    fn a_failed_handoff_resumes_the_kicker() {
        let f = Fake { kicker: Some(7), ..Fake::default() };
        assert!(take(f.clone()).is_err());
        assert_eq!(f.polls.get(), POLLS);
        assert_eq!(log(&f), ["clear", "USR1 7", "USR2 7"]);
        let f = Fake { kicker: Some(7), answer_after: Some(0), open_fails: true, ..Fake::default() };
        assert!(take(f.clone()).err().unwrap().contains("busy"));
        assert_eq!(log(&f), ["clear", "USR1 7", "USR2 7"]);
        let f = Fake { kicker: Some(7), answer_after: Some(0), pings_ok: Some(0), ..Fake::default() };
        assert!(take(f.clone()).err().unwrap().contains("ping"));
        assert_eq!(log(&f), ["clear", "USR1 7", "open", "close", "USR2 7"]);
    }
}
