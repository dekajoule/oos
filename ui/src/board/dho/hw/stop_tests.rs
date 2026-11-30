// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! STOP regressions against the production loop with virtual time. No unit is accessed.

use super::liverun::SimPort;
use super::*;
use crate::board::{DvmWant, Shared};
use crate::model::Model;
use oos_hal::dho::sim::{unit, Scene, View};
use std::sync::Arc;

fn fixture() -> Loop<SimPort> {
    fixture_with_period(Some(50_000_000_000))
}

fn fixture_with_period(period: Option<i128>) -> Loop<SimPort> {
    let m = Model::default();
    let want = settings(&m, false);
    let mut state = oos_hal::dho::seq::State::handover(want.mask, None);
    let p = state.configure(&want, None, None).unwrap().1;
    let scene = Scene {
        volts: Box::new(|_, t| (t * 1e6).sin()),
        la: None,
        first_fs: 50_000_000_000,
        period_fs: period,
        auto_fs: None,
        view: View {
            cal: std::array::from_fn(|c| (want.ch[c].scale, want.ch[c].offset)),
            dot_fs: p.dot_fs as i128,
            pre: p.pre,
            post: p.post,
        },
    };
    let (u, bar, c2h, clock) = unit(scene);
    let out = Arc::new(std::sync::Mutex::new(Shared { want: Some(want.clone()), ..Shared::default() }));
    let hw = port::Hw { bar, c2h, clock, afe: None, lines: Default::default(), port: SimPort(Some(u)) };
    Loop::new(hw, want.mask, false, "/nonexistent".into(), out)
}

#[test]
fn every_disarm_invalidates_the_whole_programmed_range() {
    for (index, valid) in [(0, false), (1, false), (2, false), (3, true)] {
        let mut l = fixture();
        let mut b = settings(&Model::default(), false);
        b.frames = 3;
        let p = l.state.configure(&b, None, None).unwrap().1;
        // DONE is absent. It cannot prove that only slot zero was touched.
        l.armed.retained = Some((b.clone(), p, index));
        l.armed.track(b, 1);
        disarm(&mut l.armed, &mut l.state, &mut l.bar, &mut l.c2h, &mut l.clock);
        assert_eq!(l.armed.retained.is_some(), valid, "retained slot {index}");
        assert!(!l.armed.is_some());
        // A later STOP cannot revive what an earlier side-unit disarm invalidated.
        disarm(&mut l.armed, &mut l.state, &mut l.bar, &mut l.c2h, &mut l.clock);
        assert_eq!(l.armed.retained.is_some(), valid);
    }
}

#[test]
fn held_edits_wait_for_run_and_side_units_finish_before_view_idle() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    lock(&l.out).hold = true;
    l.pass();
    let applied = l.config.current.clone().unwrap();
    assert_eq!(l.config.configs, 1);
    {
        let mut g = lock(&l.out);
        g.want.as_mut().unwrap().ch[0].scale *= 2.0;
        g.stop_view = Some((1e-6, 0.0));
        g.levels_want = Some((7, 0, 1));
        g.dvm_want = Some(DvmWant { ch: 0, lane: None });
    }
    l.pass();
    assert_eq!(l.config.current.as_ref().unwrap().0, applied.0);
    assert_eq!(l.config.configs, 1);
    assert_eq!(lock(&l.out).levels.as_ref().unwrap().0, 7);
    // The DVM's gate elapses on the virtual clock, independent of host load.
    oos_hal::dho::boot::Clock::sleep_us(&mut l.clock, 2_000_000);
    l.pass();
    assert!(lock(&l.out).dvm.is_some());
    {
        let mut g = lock(&l.out);
        g.hold = false;
        g.stop_view = None;
    }
    l.pass();
    assert_eq!(l.config.configs, 2);
    assert_ne!(l.config.current.as_ref().unwrap().0, applied.0);
}

#[test]
fn calibration_invalidates_the_ring_and_held_configuration_is_applied_once() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    lock(&l.out).hold = true;
    l.pass();
    let (s, p) = l.config.current.clone().unwrap();
    l.armed.retained = Some((s, p, 0));
    l.calibrate(&[], false, false);
    assert!(l.armed.retained.is_none());
    assert!(l.config.current.is_none());
    l.pass();
    l.pass();
    assert_eq!(l.config.configs, 2);
    assert!(l.armed.retained.is_none());
}

#[test]
fn an_unconfirmed_disarm_cannot_acknowledge_stop() {
    let mut l = fixture();
    let mut bar = oos_hal::dho::bus::Recorder::default();
    let mut armed = plan::Armed::default();
    armed.track(settings(&Model::default(), false), 0);
    disarm(&mut armed, &mut l.state, &mut bar, &mut l.c2h, &mut l.clock);
    assert!(armed.unconfirmed, "a log-only poll timeout must not count as STOPPED");
    let mut stop = StopRun::default();
    let result = stop.hold(
        slow::Io {
            state: &mut l.state,
            bar: &mut bar,
            c2h: &mut l.c2h,
            clock: &mut l.clock,
            out: &l.out,
            n: &mut l.n,
            stamp: 0,
        },
        &mut armed,
        None,
        &mut l.batch.raw_dma,
        &mut l.cores,
        (1, None),
    );
    assert!(result.is_ok());
    assert_eq!(lock(&l.out).final_ack, 0);
    assert!(!stop.paused);
    bar.regs.insert(0x4034, oos_hal::dho::scu::status::STOPPED);
    disarm(&mut armed, &mut l.state, &mut bar, &mut l.c2h, &mut l.clock);
    assert!(!armed.unconfirmed);
}

#[test]
fn single_takeover_is_bounded_without_timing_out_an_absent_trigger() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    lock(&l.out).want.as_mut().unwrap().single = true;
    l.pass();
    assert_eq!(l.batch.single_done, Some(0));
    assert!(l.batch.single_wait.is_some());
    let queued = lock(&l.out).queue.len();
    oos_hal::dho::boot::Clock::sleep_us(&mut l.clock, 3_000_000);
    l.pass();
    assert!(l.batch.single_wait.is_none());
    assert!(!l.armed.is_some());
    assert_eq!(lock(&l.out).queue.len(), queued);
    let line = lock(&l.out).status.clone();
    assert!(line.contains("takeover"));
    l.pass();
    assert_eq!(lock(&l.out).status, line);
    // The same hardware settings under a new SINGLE stamp must arm again.
    let before = l.n;
    lock(&l.out).stamp = 1;
    l.pass();
    assert_eq!(l.batch.single_done, Some(1));
    assert!(l.n > before);
}

#[test]
fn a_new_request_with_the_same_settings_cancels_the_old_wait() {
    let l = fixture();
    let asked = (lock(&l.out).want.clone(), crate::board::Slow::Off);
    let held = std::cell::Cell::new(0);
    let (looks, workers) = cut_waits(l.out.clone(), &asked, 0, 100, &held);
    assert!(!workers());
    lock(&l.out).stamp = 1;
    assert!(workers());
    assert!(looks());
    assert_eq!(held.get(), 0, "new identity does not consume STOP grace");
}

#[test]
fn a_single_without_a_trigger_never_starts_the_takeover_deadline() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture_with_period(None);
    {
        let mut g = lock(&l.out);
        let want = g.want.as_mut().unwrap();
        want.single = true;
        want.auto = false;
    }
    for _ in 0..3 {
        l.pass();
        assert!(l.batch.single_done.is_none());
        assert!(l.batch.single_wait.is_none());
        assert!(lock(&l.out).queue.is_empty());
        assert!(!lock(&l.out).status.contains("takeover"));
    }
}
