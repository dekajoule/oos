// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The way back from a kexec start that did not jump (`back`), on a fake system whose calls fail as a test says.

use super::*;
use std::cell::{Cell, RefCell};

/// Logs every call; call `i` (counted from 0) fails when bit `i` of `fails` is set.
#[derive(Default)]
struct Fake {
    fails: u32,
    calls: Cell<u32>,
    log: RefCell<Vec<String>>,
}

impl Fake {
    fn call(&self, what: String) -> Result<(), String> {
        let i = self.calls.get();
        self.calls.set(i + 1);
        self.log.borrow_mut().push(what.clone());
        if self.fails & 1 << i != 0 {
            return Err(format!("{} broke", what));
        }
        Ok(())
    }
}

impl Undo for Fake {
    fn unload(&self) -> Result<(), String> {
        self.call("unload".into())
    }
    fn reopen(&self) -> Result<(), String> {
        self.call("reopen".into())
    }
    fn clear(&self, event: &str) -> Result<(), String> {
        self.call(format!("clear {}", event))
    }
    fn bind_display(&self) -> Result<(), String> {
        self.call("bind".into())
    }
    fn ip(&self, args: &[&str]) -> Result<(), String> {
        self.call(format!("ip {}", args.join(" ")))
    }
    fn ui_marker(&self) -> Result<(), String> {
        self.call("marker".into())
    }
    fn ui_loop(&self) -> Result<(), String> {
        self.call("loop".into())
    }
}

/// The steps' names and the calls they make, in the order of the way back with the system stopped.
const STOPPED: [(&str, &str); 9] = [
    ("unload the kernel", "unload"),
    ("reopen /oos", "reopen"),
    ("clear the handoff", "clear failed"),
    ("bind the display", "bind"),
    ("link eth0 up", "ip link set dev eth0 up"),
    ("link usb0 up", "ip link set dev usb0 up"),
    ("route default via 192.0.2.1 dev eth0", "ip route replace default via 192.0.2.1 dev eth0"),
    ("remove /tmp/oos-ui.off", "marker"),
    ("start oos-ui-loop", "loop"),
];

fn quiet() -> Quiet {
    Quiet {
        links: vec!["eth0".into(), "usb0".into()],
        routes: vec!["default via 192.0.2.1 dev eth0".into()],
        display: true,
    }
}

// Break it catches: a way back that ends at its first failure (a link left down, oos-ui never started again), one
// that drops a failure without a report or with Ok, a report without the step's name, or steps out of today's order
// (the handoff cleared before /oos is writable again, oos-ui started before its marker is gone)
#[test]
fn every_undo_step_runs_and_each_failure_is_reported_by_name_in_order() {
    let q = quiet();
    for fails in 0..1u32 << STOPPED.len() {
        let f = Fake { fails, ..Fake::default() };
        let mut reports = Vec::new();
        let back = back(&f, "failed", true, Some(&q), |l| reports.push(l.to_string()));
        let calls: Vec<&str> = STOPPED.iter().map(|s| s.1).collect();
        assert_eq!(*f.log.borrow(), calls, "fails {:09b}", fails);
        let failed: Vec<_> = STOPPED.iter().enumerate().filter(|(i, _)| fails & 1 << i != 0).map(|(_, s)| s).collect();
        let want: Vec<String> = failed.iter().map(|(n, c)| format!("undo {}: {} broke", n, c)).collect();
        assert_eq!(reports, want, "fails {:09b}", fails);
        let names: Vec<&str> = failed.iter().map(|s| s.0).collect();
        match back {
            Ok(()) => assert!(names.is_empty(), "fails {:09b}", fails),
            Err(e) => assert!(e.ends_with(&format!("{} of its steps: {}", names.len(), names.join(", "))), "{}", e),
        }
    }
}

// Break it catches: a way back that brings back what was not stopped (oos-ui started again next to a warm restart),
// or reopens /oos that was never closed
#[test]
fn the_way_back_brings_back_only_what_was_stopped() {
    for (reopen, want) in [(false, vec!["unload", "clear refused"]), (true, vec!["unload", "reopen", "clear refused"])]
    {
        let f = Fake { fails: 1, ..Fake::default() };
        let mut reports = Vec::new();
        let back = back(&f, "refused", reopen, None, |l| reports.push(l.to_string()));
        assert_eq!(*f.log.borrow(), want);
        assert_eq!(reports, ["undo unload the kernel: unload broke"]);
        assert!(back.unwrap_err().ends_with("1 of its steps: unload the kernel"));
    }
    // a display left bound and no link down: nothing of them to bring back
    let q = Quiet { links: Vec::new(), routes: Vec::new(), display: false };
    let f = Fake::default();
    assert_eq!(back(&f, "failed", true, Some(&q), |_| panic!("nothing failed")), Ok(()));
    assert_eq!(*f.log.borrow(), ["unload", "reopen", "clear failed", "marker", "loop"]);
}

// Break it catches: a failed warm restart whose notice replaces the one before it (the undo steps that failed no
// longer named), no forced restart after a failed orderly one, or a power-cycle request after a restart that worked
#[test]
fn a_failed_warm_restart_keeps_the_notice_before_it() {
    let said = "Update abc: the kexec start failed (ping); nothing installed, restarting; undo failed in 1 of its \
                steps: reopen /oos";
    for (works, calls, power_cycle) in [
        ([true, true], vec![false], false),
        ([false, true], vec![false, true], false),
        ([false, false], vec![false, true], true),
    ] {
        let mut tried = Vec::new();
        let n = restart_notice(said, |force| {
            tried.push(force);
            works[usize::from(force)]
        });
        assert_eq!(tried, calls);
        assert_eq!(n.is_some(), power_cycle, "works {:?}: {:?}", works, n);
        if let Some(n) = n {
            assert!(n.starts_with(said), "{}", n);
            assert!(n.ends_with("; warm restart failed: power-cycle the scope, acquisition stays off"), "{}", n);
        }
    }
}
