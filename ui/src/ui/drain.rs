// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Closing the card (docs/boot.md, "Closing the card"): Power off and Restart first drain the storage owners of the
//! screen. From the tap on, the WLAN page, the self-calibration and the held save of the control FIFO refuse new
//! writes; a calibration still measuring is cancelled, as its Cancel does. The action goes to the main loop (which
//! flushes the startup setup and runs `oos-data-close close`, main.rs) once every admitted write has its result and
//! oos-usb has answered for the stick, or after `BOUND` seconds of the screen's clock. A drain that gave up is written
//! to `/oos/oos-close.report` and marked unclean for `oos-data-close`, which then does not make /oos writable again;
//! the next start reports the file once and removes it.

use super::*;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

/// How long the drain waits for the owners and oos-usb (s, `Ui::now`).
pub(super) const BOUND: f64 = 5.0;
/// The report on the card for the next start; `oos-data-close` adds a stick it had to detach.
const REPORT: &str = "oos-close.report";

/// Where the drain's marks go. None in `cargo test` unless a test sets them.
pub(super) struct Dirs {
    /// RAM: `oos-closing` (oos-usb mounts nothing new), oos-usb's answer `oos-usb.closed`, `oos-data.unclean`
    pub tmp: PathBuf,
    /// the data partition, when it is there: the report
    pub data: Option<PathBuf>,
    /// the mount table, to see whether the card came back writable after a power action that did not come
    pub mounts: PathBuf,
    /// oos-usb runs on this system and answers
    pub usb: bool,
}

#[derive(Default, Debug, PartialEq, Clone, Copy)]
enum Phase {
    /// writes are admitted
    #[default]
    Open,
    /// close began at this time of the screen for this action: no new writes
    Draining(PowerAction, f64),
    /// the action is with the main loop
    Handed,
    /// the power did not go and the card did not come back cleanly: no writes until the next start
    Shut,
}

#[derive(Default)]
pub(super) struct Closing {
    phase: Phase,
    pub(super) dirs: Option<Dirs>,
    /// the last close's report was looked for (once per start)
    looked: bool,
    /// the held save of the control FIFO (`holdsave S`): its result once written
    held: Option<Receiver<std::io::Result<()>>>,
}

impl Ui {
    /// Close has begun: owners refuse new writes.
    pub(super) fn closing(&self) -> bool {
        self.close.phase != Phase::Open
    }

    /// Power off or Restart was chosen: the drain begins (`close_poll` hands the action on).
    pub(super) fn close_begin(&mut self, a: PowerAction) {
        if self.closing() {
            return;
        }
        // the device loop can take the tap before its first frame: the marks need their places first
        self.close_look();
        self.close.phase = Phase::Draining(a, self.now);
        self.cal_close();
        if let Some(d) = &self.close.dirs {
            let _ = std::fs::remove_file(d.tmp.join("oos-usb.closed"));
            if d.usb {
                let _ = std::fs::write(d.tmp.join("oos-closing"), "");
            }
            if let Some(data) = &d.data {
                // replaced by the result of the drain; left behind only when it never came
                let _ = crate::store::write(&data.join(REPORT), b"begun\n");
            }
        }
        // nothing to wait for: handed on at once
        self.close_drain(a, self.now);
    }

    /// The owners whose admitted writes have no result yet.
    fn close_open(&mut self) -> Vec<&'static str> {
        if let Some(rx) = &self.close.held {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {}
                r => {
                    eprintln!("oos-ui: held save: {:?}", r.map(|r| r.map_err(|e| e.to_string())));
                    self.close.held = None;
                }
            }
        }
        let open = [
            ("WLAN save", self.wlan_saving()),
            ("self-cal", self.cal_owned()),
            ("held save", self.close.held.is_some()),
        ];
        open.into_iter().filter(|o| o.1).map(|o| o.0).collect()
    }

    /// Once per start, from the first frame or the first close, whichever comes first: where the marks go, and the
    /// last close's report.
    fn close_look(&mut self) {
        if self.close.looked {
            return;
        }
        self.close.looked = true;
        if !cfg!(test) {
            let data = crate::sysconf::data_partition().then(|| PathBuf::from("/oos"));
            let usb = Path::new("/bin/oos-usb").exists();
            self.close.dirs = Some(Dirs { tmp: "/tmp".into(), data, mounts: "/proc/mounts".into(), usb });
        }
        if let Some(r) = self.close.dirs.as_ref().and_then(|d| last_report(d.data.as_deref()?)) {
            eprintln!("oos-ui: last shutdown: {}", r);
            self.toast(&format!("Last power-off: {}", r));
        }
    }

    /// Each frame: the last close's report once, and the drain.
    pub(super) fn close_poll(&mut self) {
        self.close_look();
        match self.close.phase {
            Phase::Draining(a, since) => self.close_drain(a, since),
            // the main loop took the action and the screen still runs: the power did not go
            Phase::Handed if self.power.action.is_none() => {
                let d = self.close.dirs.as_ref();
                let shut = d.is_some_and(|d| {
                    let rw = d.data.as_ref().is_none_or(|data| {
                        super::startup_store::writable(&std::fs::read_to_string(&d.mounts).unwrap_or_default(), data)
                    });
                    d.tmp.join("oos-data.unclean").exists() || !rw
                });
                self.close.phase = if shut { Phase::Shut } else { Phase::Open };
                if shut {
                    eprintln!("oos-ui: power did not go; writes stay refused until the next start");
                } else if let Some(d) = d {
                    // also where no reopen ran (RAM only, a close that left /oos writable): oos-usb mounts again
                    let _ = std::fs::remove_file(d.tmp.join("oos-closing"));
                    let _ = std::fs::remove_file(d.tmp.join("oos-usb.closed"));
                }
            }
            _ => {}
        }
    }

    fn close_drain(&mut self, a: PowerAction, since: f64) {
        let mut open = self.close_open();
        let usb = self.close.dirs.as_ref().filter(|d| d.usb).map(|d| d.tmp.join("oos-usb.closed"));
        let answered = usb.as_ref().is_none_or(|p| std::fs::read_to_string(p).is_ok_and(|t| !t.trim().is_empty()));
        let waited = self.now - since;
        if (!open.is_empty() || !answered) && waited < BOUND {
            return;
        }
        if !answered {
            open.push("USB stick (no answer from oos-usb)");
        }
        let d = self.close.dirs.as_ref();
        if open.is_empty() {
            eprintln!("oos-ui: storage drained in {:.1} s", waited);
            if let Some(data) = d.and_then(|d| d.data.as_ref()) {
                let _ = std::fs::remove_file(data.join(REPORT));
            }
        } else {
            let open = open.join(", ");
            eprintln!("oos-ui: storage drain gave up after {:.1} s: {} not finished", waited, open);
            if let Some(d) = d {
                let _ = std::fs::write(d.tmp.join("oos-data.unclean"), "");
                if let Some(data) = &d.data {
                    let _ = crate::store::write(&data.join(REPORT), format!("not finished: {}\n", open).as_bytes());
                }
            }
        }
        self.close.phase = Phase::Handed;
        self.power.action = Some(a);
    }

    /// `holdsave S` (control FIFO, a check on the unit): an admitted save that takes `S` seconds, then writes
    /// `oos-holdsave.txt` on the card. Refused once close has begun.
    pub fn hold_save(&mut self, secs: f64) {
        let Some(data) = self.close.dirs.as_ref().and_then(|d| d.data.clone()) else {
            return eprintln!("oos-ui: held save: no card");
        };
        if self.closing() || self.close.held.is_some() {
            return eprintln!("oos-ui: held save refused: {}", if self.closing() { "closing" } else { "one is out" });
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let job = move || {
            std::thread::sleep(std::time::Duration::from_secs_f64(secs.clamp(0.0, 600.0)));
            let _ = tx.send(crate::store::write(&data.join("oos-holdsave.txt"), format!("{}\n", secs).as_bytes()));
        };
        if std::thread::Builder::new().name("holdsave".into()).spawn(job).is_ok() {
            eprintln!("oos-ui: held save admitted for {} s", secs);
            self.close.held = Some(rx);
        }
    }
}

/// The report the last close left on the card (`data`), once: its lines in one, and the file removed.
fn last_report(data: &Path) -> Option<String> {
    let text = std::fs::read_to_string(data.join(REPORT)).ok()?;
    let _ = std::fs::remove_file(data.join(REPORT));
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| if l.trim() == "begun" { "storage was not closed (the drain did not end)" } else { l.trim() })
        .collect();
    Some(if lines.is_empty() { "storage was not closed".into() } else { lines.join("; ") })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        ui: Ui,
        dir: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let dir = std::env::temp_dir().join(format!("oos-drain-{}-{}", name, std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for sub in ["tmp", "oos"] {
                std::fs::create_dir_all(dir.join(sub)).unwrap();
            }
            let mut ui = testkit::demo_ui();
            let mounts = dir.join("mounts");
            std::fs::write(&mounts, format!("/dev/mmcblk0p5 {} ext4 rw 0 0\n", dir.join("oos").display())).unwrap();
            ui.close.dirs = Some(Dirs { tmp: dir.join("tmp"), data: Some(dir.join("oos")), mounts, usb: true });
            Fixture { ui, dir }
        }
        /// One frame of `dt` seconds on the screen's clock.
        fn frame(&mut self, dt: f64) {
            self.ui.now += dt;
            self.ui.close_poll();
        }
        fn file(&self, rel: &str) -> Option<String> {
            std::fs::read_to_string(self.dir.join(rel)).ok()
        }
        /// An admitted write the test finishes (the fixture holds its sender).
        fn hold(&mut self) -> std::sync::mpsc::Sender<std::io::Result<()>> {
            let (tx, rx) = std::sync::mpsc::channel();
            self.ui.close.held = Some(rx);
            tx
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    // Break it catches: an action handed to the main loop (and so to `oos-data-close close`) while an admitted write
    // is still out, or a write admitted after close began.
    #[test]
    fn an_admitted_write_finishes_before_close_and_later_ones_are_refused() {
        let mut f = Fixture::new("held");
        let held = f.hold();
        f.ui.wlan_forget_for_test();
        f.ui.close_begin(PowerAction::Off);
        assert!(f.ui.closing());
        assert_eq!(f.file("tmp/oos-closing").as_deref(), Some(""), "oos-usb is asked first");
        assert_eq!(f.file("oos/oos-close.report").as_deref(), Some("begun\n"));
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "unmounted\n").unwrap();
        f.ui.hold_save(1.0);
        assert!(f.ui.close.held.is_some(), "the held write is the admitted one");
        for _ in 0..40 {
            f.frame(0.1);
            assert_eq!(f.ui.power.action, None, "the held write and the WLAN save are still out");
        }
        held.send(Ok(())).unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action, None, "the WLAN save is still out");
        f.ui.wlan_forget_for_test();
        assert_eq!(testkit::toast_text(&f.ui), Some("Shutting down: WLAN not changed"));
        f.ui.wlan_report(wlan::Report::Done(Ok("Network forgotten".into())));
        f.frame(0.1);
        assert_eq!(f.ui.power.action, Some(PowerAction::Off));
        assert!(f.ui.close.held.is_none() && !f.ui.wlan_saving(), "nothing was admitted after close began");
        assert_eq!(f.file("oos/oos-close.report"), None, "a clean drain leaves no report");
        assert_eq!(f.file("tmp/oos-data.unclean"), None);
    }

    // Break it catches: a stuck writer that holds the power-off forever, a bound that depends on the machine's
    // speed, or a gave-up drain the next start does not hear about.
    #[test]
    fn a_stuck_writer_lets_close_go_after_the_bound_and_the_next_start_reports_it() {
        let mut f = Fixture::new("stuck");
        let _held = f.hold();
        f.ui.close_begin(PowerAction::Restart);
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(BOUND - 0.01);
        assert_eq!(f.ui.power.action, None);
        f.frame(0.01);
        assert_eq!(f.ui.power.action, Some(PowerAction::Restart));
        assert_eq!(f.file("tmp/oos-data.unclean").as_deref(), Some(""), "oos-data-close will not reopen");
        assert_eq!(f.file("oos/oos-close.report").as_deref(), Some("not finished: held save\n"));
        // the power did not go: writes stay refused
        f.ui.power.action = None;
        f.frame(0.1);
        assert!(f.ui.closing());
        // the next start
        let dirs = f.ui.close.dirs.take();
        f.ui = testkit::demo_ui();
        f.ui.close.dirs = dirs;
        f.frame(0.1);
        assert_eq!(testkit::toast_text(&f.ui), Some("Last power-off: not finished: held save"));
        assert_eq!(f.file("oos/oos-close.report"), None, "reported once");
    }

    // Break it catches: a close that does not wait for oos-usb's answer, or waits for ever without it.
    #[test]
    fn oos_usb_answers_for_the_stick_or_the_bound_names_it() {
        let mut f = Fixture::new("usb");
        f.ui.close_begin(PowerAction::Off);
        f.frame(1.0);
        assert_eq!(f.ui.power.action, None, "no answer from oos-usb yet");
        f.frame(BOUND);
        assert_eq!(f.ui.power.action, Some(PowerAction::Off));
        let report = f.file("oos/oos-close.report").unwrap();
        assert_eq!(report, "not finished: USB stick (no answer from oos-usb)\n");
    }

    // Break it catches: writes refused for good after a clean close whose power action did not come.
    #[test]
    fn a_clean_close_whose_power_did_not_go_admits_writes_again() {
        let mut f = Fixture::new("again");
        f.ui.close_begin(PowerAction::Off);
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action.take(), Some(PowerAction::Off));
        f.frame(0.1);
        assert!(!f.ui.closing());
        assert_eq!(f.file("tmp/oos-closing"), None, "oos-usb mounts again");
    }

    // Break it catches: a power tap the device loop takes before its first frame, which found no places for the marks
    // (no /tmp/oos-closing, no wait for oos-usb) or wrote "begun" before the last close's report was read.
    #[test]
    fn a_tap_before_the_first_frame_asks_oos_usb_and_keeps_the_last_report() {
        let mut f = Fixture::new("first");
        std::fs::write(f.dir.join("oos").join(REPORT), "not finished: held save\n").unwrap();
        f.ui.close_begin(PowerAction::Off);
        assert_eq!(testkit::toast_text(&f.ui), Some("Last power-off: not finished: held save"));
        assert_eq!(f.file("tmp/oos-closing").as_deref(), Some(""), "oos-usb is asked");
        assert_eq!(f.file("oos/oos-close.report").as_deref(), Some("begun\n"));
        f.frame(0.1);
        assert_eq!(f.ui.power.action, None, "oos-usb has not answered");
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action, Some(PowerAction::Off));
        assert_eq!(f.file("oos/oos-close.report"), None);
    }

    // Break it catches: a close in the gap between the acquisition thread taking the request and its first progress,
    // when neither `cal_req` nor `cal_progress` shows the run that will still write /oos/cal.
    #[test]
    fn a_self_cal_taken_but_without_progress_holds_the_close() {
        let mut f = Fixture::new("cal");
        let shared: crate::board::HwShared = Default::default();
        let dirs = f.ui.close.dirs.take();
        f.ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        f.ui.close.dirs = dirs;
        f.ui.selfcal_remote("1", false);
        // the acquisition thread takes the request (hw.rs) and has not reported progress yet
        assert!(shared.lock().unwrap().cal_req.take().is_some());
        f.ui.close_begin(PowerAction::Off);
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action, None, "the run still owns the card");
        shared.lock().unwrap().cal_result = Some(Err("self-cal: cancelled".into()));
        f.frame(0.1);
        assert_eq!(f.ui.power.action, Some(PowerAction::Off));
        assert_eq!(f.file("oos/oos-close.report"), None, "a clean drain");
    }

    // Break it catches: a request the close dropped before the thread took it, waited for until the bound.
    #[test]
    fn a_self_cal_not_taken_yet_is_dropped_and_not_waited_for() {
        let mut f = Fixture::new("caldrop");
        let shared: crate::board::HwShared = Default::default();
        let dirs = f.ui.close.dirs.take();
        f.ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        f.ui.close.dirs = dirs;
        f.ui.selfcal_remote("1", false);
        f.ui.close_begin(PowerAction::Restart);
        assert!(shared.lock().unwrap().cal_req.is_none(), "dropped");
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action, Some(PowerAction::Restart));
    }

    #[test]
    fn a_close_that_never_ended_is_reported_by_its_mark() {
        let f = Fixture::new("begun");
        std::fs::write(f.dir.join("oos").join(REPORT), "begun\nstick: not unmounted, detached\n").unwrap();
        assert_eq!(
            last_report(&f.dir.join("oos")).as_deref(),
            Some("storage was not closed (the drain did not end); stick: not unmounted, detached")
        );
        assert_eq!(last_report(&f.dir.join("oos")), None);
    }
}
