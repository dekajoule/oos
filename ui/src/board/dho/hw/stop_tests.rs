// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! STOP regressions against the production loop with virtual time. No unit is accessed.

use super::liverun::SimPort;
use super::*;
use crate::board::policy::capture::{Stop, Takeover};
use crate::board::{DvmWant, Frame, Shared};
use crate::model::Model;
use oos_hal::dho::sim::{unit, Scene, View};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::Arc;

/// Hide STOPPED without changing the simulated engine, to exercise a failed confirmation on the real loop.
struct FaultBar {
    inner: oos_hal::dho::sim::Bar,
    hide_stopped: bool,
    stops: usize,
}

impl oos_hal::dho::bus::Bus for FaultBar {
    fn wr(&mut self, off: u32, v: u32) {
        self.stops += usize::from(off == 0x1000 && v & 1 != 0);
        self.inner.wr(off, v);
    }

    fn rd(&mut self, off: u32) -> u32 {
        let value = self.inner.rd(off);
        if self.hide_stopped && off == 0x4034 {
            value & !oos_hal::dho::scu::status::STOPPED
        } else {
            value
        }
    }
}

/// The simulated C2H stream, its transfers counted, and failing while `fail` is set; `during` runs at each transfer
/// (the screen acting while the thread reads).
struct FaultStream {
    inner: oos_hal::dho::sim::Stream,
    fail: bool,
    reads: usize,
    during: Option<Box<dyn FnMut()>>,
}

impl std::io::Read for FaultStream {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.reads += 1;
        if let Some(f) = self.during.as_mut() {
            f();
        }
        match self.fail {
            true => Err(std::io::ErrorKind::TimedOut.into()),
            false => self.inner.read(b),
        }
    }
}

struct FaultPort(SimPort);

impl port::Port for FaultPort {
    type Bus = FaultBar;
    type Stream = FaultStream;
    type Afe = <SimPort as port::Port>::Afe;
    type Lines = <SimPort as port::Port>::Lines;
    type Clock = <SimPort as port::Port>::Clock;
    type Gen = <SimPort as port::Port>::Gen;

    fn open_gen(&mut self) -> std::io::Result<Self::Gen> {
        self.0.open_gen()
    }
}

fn fixture() -> Loop<FaultPort> {
    fixture_with_period(Some(50_000_000_000))
}

fn fixture_with_period(period: Option<i128>) -> Loop<FaultPort> {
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
    let hw = port::Hw {
        bar: FaultBar { inner: bar, hide_stopped: false, stops: 0 },
        c2h: FaultStream { inner: c2h, fail: false, reads: 0, during: None },
        clock,
        afe: None,
        lines: Default::default(),
        port: FaultPort(SimPort(Some(u))),
    };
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
        l.armed.retained = Some((b.clone(), p, index, 0));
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
fn clear_cancels_a_pending_stop_view_before_the_next_pass() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    l.pass();
    assert!(l.armed.retained.is_some(), "a capture is available for STOP replay");
    lock(&l.out).hold = true;
    l.pass();
    let (settings, plan) = l.config.current.clone().unwrap();
    l.armed.retained = Some((settings, plan, 0, 0));
    lock(&l.out).stop_view = Some((1e-6, 0.0));
    let source = crate::wave::Source::Hw { shared: l.out.clone(), seen: 0 };
    source.hw_clear(&mut Model::default());
    l.pass();
    assert!(lock(&l.out).replay.is_none(), "CLEAR must cancel the pending view");
}

/// Workers whose ledger refuses every retained record while `full` is set, and charges them after; it counts what it
/// was asked (`asked`), what it charged and what came back (`released`).
struct Retained {
    full: AtomicBool,
    counters: &'static crate::board::pipe::Counters,
    asked: AtomicUsize,
    charged: AtomicUsize,
    released: Arc<AtomicUsize>,
}

impl Retained {
    fn full() -> &'static Retained {
        let n = AtomicUsize::default;
        let counters = Box::leak(Box::default());
        Box::leak(Box::new(Retained {
            full: true.into(),
            counters,
            asked: n(),
            charged: n(),
            released: Arc::default(),
        }))
    }
    /// (asked, charged, released)
    fn counts(&self) -> (usize, usize, usize) {
        let n = |a: &AtomicUsize| a.load(Relaxed);
        (n(&self.asked), n(&self.charged), n(&self.released))
    }
}

struct Charge(Arc<AtomicUsize>);

impl crate::board::pipe::Held for Charge {
    fn release(self: Box<Self>) {
        self.0.fetch_add(1, Relaxed);
    }
}

impl crate::board::pipe::Workers for Retained {
    fn accepting(&self) -> bool {
        false
    }
    fn retain(&self) -> crate::board::pipe::Retain {
        self.asked.fetch_add(1, Relaxed);
        if self.full.load(Relaxed) {
            return crate::board::pipe::Retain::Refused(self.counters);
        }
        self.charged.fetch_add(1, Relaxed);
        crate::board::pipe::Retain::Charged(Box::new(Charge(self.released.clone())))
    }
    fn take_buffer(&self) -> Option<Box<dyn std::any::Any + Send>> {
        None
    }
    fn feed(&self, _: crate::board::pipe::Feed) {}
    fn help(&self, _: &mut crate::board::pipe::Helper) -> bool {
        false
    }
    fn help_done(&self, _: &mut crate::board::pipe::Helper) {}
}

// Break it catches (review of #812): a STOP view whose record the retained bound refused marked as read, so the view
// was never read again once there was room, and the screen kept a record of another view until the view changed.
#[test]
fn a_refused_stop_view_is_read_again_once_the_retained_bound_has_room() {
    let _out = crate::drawpipe::keep_out();
    let mut l = stopped();
    let w = Retained::full();
    let _workers = crate::board::pipe::stand_in(w);
    lock(&l.out).stop_view = Some((1e-6, 0.0));
    l.pass();
    assert!(lock(&l.out).replay.is_none(), "refused at the bound: nothing kept");
    w.full.store(false, Relaxed);
    l.pass();
    assert!(lock(&l.out).replay.is_some(), "the same view read again once there is room");
}

// Break it catches: a STOP view's record kept for the screen although the screen moved during its read to another view,
// or to another stamp (a held settings change, a Clear), so the next step showed the record of the view before; or the
// view the screen holds then never read, as if it had been.
#[test]
fn a_stop_view_read_while_the_screen_moved_on_is_not_kept() {
    type Move = fn(&mut Shared);
    let moves: [(&str, Move); 2] = [("view", |g| g.stop_view = Some((2e-6, 0.0))), ("stamp", |g| g.stamp += 1)];
    for (what, moved) in moves {
        let _out = crate::drawpipe::keep_out();
        let mut l = stopped();
        lock(&l.out).stop_view = Some((1e-6, 0.0));
        let out = l.out.clone();
        l.c2h.during = Some(Box::new(move || moved(&mut lock(&out))));
        let reads = l.c2h.reads;
        l.pass();
        l.c2h.during = None;
        assert!(l.c2h.reads > reads, "{what}: the view was read");
        assert!(lock(&l.out).replay.is_none(), "{what}: read for what the screen left, not kept");
        l.pass();
        let g = lock(&l.out);
        let now = (g.stop_view, g.stamp);
        assert_eq!(g.replay.as_ref().map(|r| (Some(r.view), r.stamp)), Some(now), "{what}: what the screen holds read");
    }
}

// Break it catches: the view went to another and back with no pass of the thread between: the screen dropped the record
// of the first view at the second, while the thread still had the first marked as read, so back at the first view it
// was never read again and the screen kept the record from before.
#[test]
fn a_view_left_and_come_back_to_before_the_next_pass_is_shown() {
    let _out = crate::drawpipe::keep_out();
    let mut l = stopped();
    let mut source = crate::wave::Source::Hw { shared: l.out.clone(), seen: 0 };
    let (a, b) = ((1e-6, 0.0), (2e-6, 0.0));
    lock(&l.out).stop_view = Some(a);
    l.pass();
    assert!(lock(&l.out).replay.is_some(), "A read");
    assert!(source.hw_stop(Some(b)).is_none(), "A's record not shown at B");
    let mut back = source.hw_stop(Some(a));
    for _ in 0..2 {
        l.pass();
        back = back.or_else(|| source.hw_stop(Some(a)));
    }
    assert!(back.is_some(), "A shown again back at A");
    // the screen stays at B: B is read and shown
    assert!(source.hw_stop(Some(b)).is_none());
    l.pass();
    assert!(source.hw_stop(Some(b)).is_some(), "B read and shown");
}

/// A loop stopped on a record in the ring, its views not asked for yet.
fn stopped() -> Loop<FaultPort> {
    let mut l = fixture();
    l.pass();
    lock(&l.out).hold = true;
    l.pass();
    let (settings, plan) = l.config.current.clone().unwrap();
    l.armed.retained = Some((settings, plan, 0, 0));
    l
}

// Break it catches (#1038): a view read again in STOP after a held settings change carried only the stamp of the view
// asked for (`Replay`), so the screen took its samples, of the settings before, for a capture of the new ones on RUN.
// Read under the stamp of its batch it keeps that stamp alone.
#[test]
fn a_stop_view_keeps_the_stamp_of_the_batch_its_samples_are() {
    let _out = crate::drawpipe::keep_out();
    // nothing armed ahead over the record (as for a record read in part, `prearm_keeps_replay`): the STOP keeps it
    super::plan::force_prearm(Some(false));
    let mut l = fixture();
    lock(&l.out).stamp = 7;
    l.pass();
    lock(&l.out).hold = true;
    l.pass();
    assert!(l.armed.retained.is_some(), "the record of the batch read under stamp 7 kept for the views");
    let read = |l: &mut Loop<FaultPort>, stamp: u64, view: (f64, f64)| {
        {
            let mut g = lock(&l.out);
            (g.stamp, g.stop_view) = (stamp, Some(view));
        }
        l.pass();
        let g = lock(&l.out);
        let r = g.replay.as_ref().expect("the view read again");
        (r.stamp, r.frame().stamp, r.frame().captured, r.frame().capture_stamp())
    };
    assert_eq!(read(&mut l, 7, (1e-6, 0.0)), (7, 7, Some(7), 7), "under the stamp of its batch");
    assert_eq!(
        read(&mut l, 8, (2e-6, 0.0)),
        (8, 8, Some(7), 7),
        "a held change: the view's stamp, the samples' before"
    );
    super::plan::force_prearm(None);
}

// Break it catches (review of #1070): a STOP after a RUN that had read no new batch yet took the identity of the record
// retained by the STOP before as unknown (`hold` had no batch to name it), so its views read again from the same old
// samples carried only the stamp of the new view and passed for a capture of the new settings.
#[test]
fn a_stop_after_a_run_without_a_new_batch_keeps_the_identity_of_the_retained_record() {
    let _out = crate::drawpipe::keep_out();
    super::plan::force_prearm(Some(false));
    let mut l = fixture();
    lock(&l.out).stamp = 7;
    l.pass();
    lock(&l.out).hold = true;
    l.pass();
    assert!(l.armed.retained.is_some(), "the record of the batch read under stamp 7 kept for the views");
    // RUN after an edit (stamp 8): the thread has read no batch of it when the next STOP comes
    {
        let mut g = lock(&l.out);
        (g.hold, g.stamp) = (false, 8);
    }
    l.stop.paused = false;
    l.batch.fresh = None;
    lock(&l.out).hold = true;
    l.pass();
    assert!(l.armed.retained.is_some(), "the record of stamp 7 is still the one retained");
    {
        let mut g = lock(&l.out);
        g.stop_view = Some((3e-6, 0.0));
    }
    l.pass();
    let g = lock(&l.out);
    let r = g.replay.as_ref().expect("the view read again");
    assert_eq!((r.stamp, r.frame().captured, r.frame().capture_stamp()), (8, Some(7), 7), "still the samples of 7");
    drop(g);
    super::plan::force_prearm(None);
}

// Break it catches (review of #1070): a STOP whose first disarm was unconfirmed dropped the batch read by the pass
// before, so when a retry confirmed it the hold saw no batch, named the retained record unknown, and its views read
// again from the old samples carried only the stamp of the new view.
#[test]
fn an_unconfirmed_stop_keeps_the_identity_of_the_batch_over_the_retry() {
    let _out = crate::drawpipe::keep_out();
    super::plan::force_prearm(Some(false));
    let mut l = fixture();
    lock(&l.out).stamp = 7;
    l.pass();
    // something armed over the record when the STOP comes, and its STOPPED hidden
    let (applied, _) = l.config.current.clone().unwrap();
    l.armed.track(applied, 7);
    l.bar.hide_stopped = true;
    lock(&l.out).hold = true;
    l.pass();
    assert!(l.armed.unconfirmed, "STOPPED not seen: the STOP is unconfirmed");
    l.bar.hide_stopped = false;
    l.pass();
    assert!(!l.armed.unconfirmed, "the retry saw STOPPED");
    assert!(l.armed.retained.is_some(), "the record of the batch read under stamp 7 kept for the views");
    {
        let mut g = lock(&l.out);
        (g.stamp, g.stop_view) = (8, Some((3e-6, 0.0)));
    }
    l.pass();
    let g = lock(&l.out);
    let r = g.replay.as_ref().expect("the view read again");
    assert_eq!((r.stamp, r.frame().captured, r.frame().capture_stamp()), (8, Some(7), 7), "still the samples of 7");
    drop(g);
    super::plan::force_prearm(None);
}

// Break it catches (review of #1070): a pass that read a batch and then returned early (a publication since the
// request, `req.stamp != stamp`) dropped the batch read, so the next STOP, with no batch to name the record just
// retained, kept the identity of the record before it: the views carried the stamp of the older batch.
#[test]
fn a_batch_read_before_an_early_return_gives_the_retained_record_its_own_identity() {
    let _out = crate::drawpipe::keep_out();
    super::plan::force_prearm(Some(false));
    let mut l = fixture();
    lock(&l.out).stamp = 7;
    l.pass();
    lock(&l.out).hold = true;
    l.pass();
    // RUN after an edit (stamp 8): its batch is read, retains its record, and the pass that read it is the last the
    // thread remembers it from, as after an early return (`Loop::pass` takes `batch.fresh` away at its top)
    {
        let mut g = lock(&l.out);
        (g.hold, g.stamp) = (false, 8);
    }
    l.pass();
    assert!(l.batch.fresh.as_ref().is_some_and(|f| f.4 == 8), "a batch read under stamp 8");
    l.batch.fresh = None;
    lock(&l.out).hold = true;
    l.pass();
    {
        let mut g = lock(&l.out);
        g.stop_view = Some((3e-6, 0.0));
    }
    l.pass();
    let g = lock(&l.out);
    let r = g.replay.as_ref().expect("the view read again");
    assert_eq!((r.stamp, r.frame().capture_stamp()), (8, 8), "the samples of the batch read under stamp 8");
    drop(g);
    super::plan::force_prearm(None);
}

// Break it catches (review of #1070): a batch of no frames (`Fresh` with count 0) is a batch read, but it retains no
// record (`Armed::took`), so the hold took the identity of the record still retained from it and cleared it: the views
// read again from the old samples carried only the stamp of the new view.
#[test]
fn a_batch_of_no_frames_leaves_the_identity_of_the_retained_record() {
    let _out = crate::drawpipe::keep_out();
    super::plan::force_prearm(Some(false));
    let mut l = fixture();
    lock(&l.out).stamp = 7;
    l.pass();
    lock(&l.out).hold = true;
    l.pass();
    // RUN after an edit (stamp 8) whose batch holds no frame
    {
        let mut g = lock(&l.out);
        (g.hold, g.stamp) = (false, 8);
    }
    l.stop.paused = false;
    let (applied, p) = l.config.current.clone().expect("configured");
    l.batch.fresh = Some((applied, p, 0, false, 8, None));
    lock(&l.out).hold = true;
    l.pass();
    assert!(l.armed.retained.is_some(), "the record of stamp 7 is still the one retained");
    {
        let mut g = lock(&l.out);
        g.stop_view = Some((3e-6, 0.0));
    }
    l.pass();
    let g = lock(&l.out);
    let r = g.replay.as_ref().expect("the view read again");
    assert_eq!((r.stamp, r.frame().capture_stamp()), (8, 7), "still the samples of 7");
    drop(g);
    super::plan::force_prearm(None);
}

// Break it catches (#812, "Not in this PR"): the view was read over C2H and decoded before its charge was asked for,
// so every retry at a full bound repeated the transfer and the decode.
#[test]
fn a_full_retained_bound_costs_no_read_of_the_stop_view() {
    use oos_hal::dho::boot::Clock;
    let _out = crate::drawpipe::keep_out();
    let mut l = stopped();
    let w = Retained::full();
    w.full.store(false, Relaxed);
    let _workers = crate::board::pipe::stand_in(w);
    // the record shown, then the bound full
    assert!(lock(&l.out).keep_replay(Frame { seq: u64::MAX, ..Frame::default() }));
    w.full.store(true, Relaxed);
    lock(&l.out).stop_view = Some((1e-6, 0.0));
    let shown = |l: &Loop<FaultPort>| lock(&l.out).replay.as_ref().map(|k| k.frame().seq);
    for retry in 1..=3 {
        let (reads, decoded, t) = (l.c2h.reads, l.n, l.clock.now_us());
        l.pass();
        assert_eq!((l.c2h.reads, l.n), (reads, decoded), "retry {retry}: no transfer, no decode");
        assert!(l.clock.now_us() - t >= 20_000, "retry {retry}: paced as an idle pass");
        assert_eq!(shown(&l), Some(u64::MAX), "retry {retry}: the record before it stays");
    }
    // the view's charge asked once a retry, after the record above
    assert_eq!(w.counts(), (4, 1, 0));
    w.full.store(false, Relaxed);
    let (reads, decoded) = (l.c2h.reads, l.n);
    l.pass();
    assert!(l.c2h.reads > reads, "read once there is room");
    assert_eq!((l.n, shown(&l)), (decoded + 1, Some(decoded + 1)));
    assert_eq!(w.counts(), (5, 2, 1), "kept under the charge taken before the read, the record before it let go");
    l.pass();
    assert_eq!((w.counts(), l.n), ((5, 2, 1), decoded + 1), "a view is read once");
    lock(&l.out).replay = None;
    assert_eq!(w.counts(), (5, 2, 2), "the charge leaves with the record");
}

#[test]
fn a_failed_read_of_the_stop_view_gives_its_charge_back() {
    let _out = crate::drawpipe::keep_out();
    let mut l = stopped();
    let w = Retained::full();
    w.full.store(false, Relaxed);
    let _workers = crate::board::pipe::stand_in(w);
    lock(&l.out).stop_view = Some((1e-6, 0.0));
    l.c2h.fail = true;
    let (reads, decoded) = (l.c2h.reads, l.n);
    l.pass();
    assert!(l.c2h.reads > reads, "the read was tried");
    assert_eq!(l.n, decoded, "nothing decoded");
    assert!(lock(&l.out).replay.is_none());
    assert_eq!(w.counts(), (1, 1, 1), "charged before the read, given back when it failed");
    assert!(l.armed.retained.is_none(), "the failed read recovers as before: the ring's record is gone");
}

#[test]
fn calibration_invalidates_the_ring_and_held_configuration_is_applied_once() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    lock(&l.out).hold = true;
    l.pass();
    let (s, p) = l.config.current.clone().unwrap();
    l.armed.retained = Some((s, p, 0, 0));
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
    assert!(!armed.needs_configure());
    bar.regs.insert(0x4034, 0);
    armed.track(settings(&Model::default(), false), 0);
    for _ in 0..2 {
        disarm(&mut armed, &mut l.state, &mut bar, &mut l.c2h, &mut l.clock);
        assert!(!armed.needs_configure(), "a confirmed retry resets the failure budget");
    }
}

#[test]
fn failed_disarms_reconfigure_once_then_resume_with_held_edits_still_pending() {
    let _workers = crate::drawpipe::keep_out();
    for held in [false, true] {
        let mut l = fixture();
        lock(&l.out).hold = true;
        l.pass();
        let (applied, p) = l.config.current.clone().unwrap();
        l.armed.retained = Some((applied.clone(), p, 3, 0));
        l.armed.track(applied.clone(), 0);
        l.bar.hide_stopped = true;
        disarm(&mut l.armed, &mut l.state, &mut l.bar, &mut l.c2h, &mut l.clock);
        assert!(l.armed.retained.is_some(), "the nonoverlapping slot survives the initial disarm");
        {
            let mut g = lock(&l.out);
            g.hold = held;
            g.final_req = 1;
            g.want.as_mut().unwrap().ch[0].scale *= 2.0;
            g.stamp = 1;
        }
        l.pass();
        assert!(l.armed.unconfirmed);
        assert_eq!(l.config.configs, 1);
        assert_eq!(lock(&l.out).final_ack, 0);
        l.pass();
        assert!(!l.armed.unconfirmed, "three failed confirmations must fall back to configure");
        assert!(l.armed.retained.is_none(), "recovery invalidates every ring slot");
        assert!(l.armed.take_disarm_error().is_none(), "the failure was reported once");
        assert_eq!(l.config.configs, 2);
        assert_eq!(lock(&l.out).final_ack, 0, "recovery finishes before STOP is acknowledged");
        assert_eq!(l.config.current.as_ref().unwrap().0 == applied, held);
        assert_eq!(l.config.stamp, u64::from(!held));
        if held {
            l.pass();
            assert_eq!(lock(&l.out).final_ack, 1);
            assert_eq!(l.config.configs, 2, "held recovery configures only once");
            lock(&l.out).hold = false;
        }
        let before = l.n;
        l.pass();
        assert!(l.n > before, "RUN resumes acquisition even if STOPPED stays absent");
        assert_eq!(l.config.configs, if held { 3 } else { 2 });
    }
}

#[test]
fn failed_recovery_keeps_stop_unacknowledged_without_more_disarm_attempts() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    let want = lock(&l.out).want.clone().unwrap();
    l.armed.track(want, 0);
    l.bar.hide_stopped = true;
    disarm(&mut l.armed, &mut l.state, &mut l.bar, &mut l.c2h, &mut l.clock);
    {
        let mut g = lock(&l.out);
        g.hold = true;
        g.final_req = 1;
        g.want.as_mut().unwrap().trig_src = 0;
        g.slow = Slow::Roll;
    }
    for _ in 0..4 {
        l.pass();
        assert!(l.armed.unconfirmed);
        assert_eq!(lock(&l.out).final_ack, 0);
        assert_eq!(l.config.configs, 0);
        assert_eq!(l.config.mode, Slow::Off, "a failed configuration is not the applied mode");
    }
    assert_eq!(l.bar.stops, 3, "a failed configuration must not restart disarm retries");
    assert!(l.armed.take_disarm_error().is_none());
    {
        let mut g = lock(&l.out);
        g.want.as_mut().unwrap().trig_src = 1;
        g.slow = Slow::Off;
    }
    l.pass();
    assert!(!l.armed.unconfirmed);
    assert_eq!(l.config.configs, 1);
    l.pass();
    assert_eq!(lock(&l.out).final_ack, 1);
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

#[test]
fn start_after_a_clean_stop_passes_at_once_and_a_wait_is_logged_once_a_stop() {
    let mut stop = StopRun::default();
    assert_eq!(stop.gate(Ok(())), Ok(()), "a clean STOP: RUN as before");
    let line = |n: &str| Err(Some(format!("RUN waits for the stopped run: {} still in use", n)));
    assert_eq!(stop.gate(Err(2)), line("2 read-out buffers"));
    assert_eq!(stop.gate(Err(1)), Err(None));
    assert_eq!(stop.gate(Ok(())), Ok(()), "the start after a logged wait");
    assert_eq!(stop.gate(Ok(())), Ok(()));
    // the wait of a later RUN is logged again, and so is the one after a STOP while RUN waits
    assert_eq!(stop.gate(Err(1)), line("1 read-out buffer"));
    stop.held();
    assert_eq!(stop.gate(Err(1)), line("1 read-out buffer"));
}

/// A STOP held from the next pass on, with a final-frame request and a batch armed: the STOP's stop pulse is the hold's.
fn stop_with_a_batch_armed(l: &mut Loop<FaultPort>) {
    let want = lock(&l.out).want.clone().unwrap();
    l.armed.track(want, 0);
    let mut g = lock(&l.out);
    (g.hold, g.final_req) = (true, 1);
}

// Break it catches: a STOP whose STOPPED never comes acknowledged or shown as an observed one, reported only after the
// retries ran out, or turned into an observed one by the reconfiguration that ends them
#[test]
fn a_stop_whose_stopped_never_comes_is_unconfirmed_not_observed() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    stop_with_a_batch_armed(&mut l);
    l.bar.hide_stopped = true;
    l.pass();
    assert_eq!(l.stop.stop_seen(), Stop::Unconfirmed);
    assert_eq!(lock(&l.out).final_ack, 0, "not acknowledged");
    assert!(lock(&l.out).status.starts_with("STOP not confirmed"), "reported at the first failure");
    for _ in 0..3 {
        l.pass();
        assert_eq!(l.stop.stop_seen(), Stop::Unconfirmed);
    }
    assert_eq!(l.bar.stops, 3, "retried, then reconfigured");
    assert_eq!(lock(&l.out).final_ack, 1, "acknowledged after the reconfiguration");
    assert_eq!(l.stop.stop_seen(), Stop::Unconfirmed, "STOPPED was never seen");
    lock(&l.out).hold = false;
    l.pass();
    assert_eq!(l.stop.stop_seen(), Stop::Running, "RUN ends the STOP's state");
}

// Break it catches: an observed STOP reported as unconfirmed, a STOP with nothing armed claimed as observed, or a
// retry that saw STOPPED leaving the STOP unconfirmed
#[test]
fn an_observed_stop_is_told_apart_from_an_unconfirmed_and_an_unarmed_one() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    stop_with_a_batch_armed(&mut l);
    l.pass();
    assert_eq!(l.stop.stop_seen(), Stop::Observed);
    assert_eq!(lock(&l.out).final_ack, 1);
    assert!(!lock(&l.out).status.contains("STOP"), "an observed STOP is no notice");
    l.pass();
    assert_eq!(l.stop.stop_seen(), Stop::Observed, "a held pass with nothing to stop keeps it");

    let mut l = fixture();
    {
        let mut g = lock(&l.out);
        (g.hold, g.final_req) = (true, 1);
    }
    l.pass();
    assert_eq!(l.stop.stop_seen(), Stop::Unarmed, "no stop pulse, no STOPPED poll");
    assert_eq!(lock(&l.out).final_ack, 1);

    let mut l = fixture();
    stop_with_a_batch_armed(&mut l);
    l.bar.hide_stopped = true;
    l.pass();
    assert_eq!(l.stop.stop_seen(), Stop::Unconfirmed);
    l.bar.hide_stopped = false;
    l.pass();
    assert_eq!(l.stop.stop_seen(), Stop::Observed, "STOPPED seen on the retry");
    assert_eq!(lock(&l.out).final_ack, 1);
}

// Break it catches: the core trim writing ADC offsets while a completed SINGLE's record is the one shown and read
// again, before the screen took it
#[test]
fn the_core_trim_waits_while_a_completed_single_is_shown() {
    let _workers = crate::drawpipe::keep_out();
    super::trim::force_core_offset(Some(true));
    let mut l = fixture();
    lock(&l.out).want.as_mut().unwrap().single = true;
    l.pass();
    assert_eq!(l.batch.single_done, Some(0));
    assert!(l.trim.pending(), "the trim waits for its configuration to stand");
    // past the trim's wait, within the takeover's bound
    oos_hal::dho::boot::Clock::sleep_us(&mut l.clock, 2_500_000);
    l.pass();
    assert!(l.trim.pending(), "deferred after the SINGLE completed");
    lock(&l.out).stamp = 1;
    l.pass();
    assert!(!l.trim.pending(), "the next SINGLE takes it");
    super::trim::force_core_offset(None);
}

// Break it catches: a takeover on a pass that only reads a view again leaving the deadline running, so a hold released
// under the same press reports a missed takeover; or a missed takeover forgotten at the late hold
#[test]
fn the_takeover_of_a_completed_single_ends_its_deadline_on_every_held_pass() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    lock(&l.out).want.as_mut().unwrap().single = true;
    l.pass();
    assert_eq!(l.stop.takeover(), Takeover::Waiting);
    assert!(l.armed.retained.is_some(), "the record stays in the ring");
    {
        let mut g = lock(&l.out);
        (g.hold, g.stop_view) = (true, Some((1e-6, 0.0)));
    }
    l.pass();
    assert_eq!(l.stop.takeover(), Takeover::Taken);
    {
        let mut g = lock(&l.out);
        (g.hold, g.stop_view) = (false, None);
    }
    oos_hal::dho::boot::Clock::sleep_us(&mut l.clock, 3_000_000);
    l.pass();
    assert!(!lock(&l.out).status.contains("takeover"), "taken: no missed takeover");
    assert_eq!(l.stop.takeover(), Takeover::Taken);

    let mut l = fixture();
    lock(&l.out).want.as_mut().unwrap().single = true;
    l.pass();
    oos_hal::dho::boot::Clock::sleep_us(&mut l.clock, 3_000_000);
    l.pass();
    assert_eq!(l.stop.takeover(), Takeover::Missed);
    lock(&l.out).hold = true;
    l.pass();
    assert_eq!(l.stop.takeover(), Takeover::Missed, "a late hold keeps the diagnosis");
    {
        let mut g = lock(&l.out);
        (g.hold, g.stamp) = (false, 1);
    }
    l.pass();
    assert_eq!(l.batch.single_done, Some(1));
    assert_eq!(l.stop.takeover(), Takeover::Waiting, "the next SINGLE starts over");
}

// Break it catches: a SINGLE's deadline left set when a RUN arms before the screen held, so a later STOP reads as the
// takeover of that SINGLE (`:SINGle;:RUN`, then `:STOP`)
#[test]
fn a_stop_after_a_run_that_followed_a_single_is_no_takeover() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    lock(&l.out).want.as_mut().unwrap().single = true;
    l.pass();
    assert_eq!(l.stop.takeover(), Takeover::Waiting);
    {
        let mut g = lock(&l.out);
        g.want.as_mut().unwrap().single = false;
        g.stamp = 1;
    }
    l.pass();
    assert_eq!(l.stop.takeover(), Takeover::None, "the RUN ends it");
    assert!(l.batch.single_wait.is_none(), "and its deadline");
    lock(&l.out).hold = true;
    l.pass();
    assert_eq!(l.stop.takeover(), Takeover::None, "a STOP is no takeover");
}

// Break it catches: a taken SINGLE's takeover kept through a RUN that does not go through the batches (roll, segments)
#[test]
fn a_run_in_roll_or_segments_ends_the_takeover() {
    let _workers = crate::drawpipe::keep_out();
    for case in ["roll", "segments"] {
        let mut l = fixture();
        lock(&l.out).want.as_mut().unwrap().single = true;
        l.pass();
        lock(&l.out).hold = true;
        l.pass();
        assert_eq!(l.stop.takeover(), Takeover::Taken, "{case}");
        {
            let mut g = lock(&l.out);
            g.hold = false;
            let want = g.want.as_mut().unwrap();
            want.single = false;
            if case == "segments" {
                want.segments = Some(oos_hal::dho::seq::Segments { n: 4, interval: 0.0 });
                (g.seg.running, g.seg.run) = (true, 1);
            } else {
                g.slow = Slow::Roll;
            }
        }
        l.pass();
        assert_eq!(l.stop.takeover(), Takeover::None, "{case}: RUN ends it");
    }
}

// Break it catches: a STOP during hardware segments read as running from the second on (arming stays paused)
#[test]
fn every_stop_of_segments_has_its_state_and_every_run_ends_it() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    {
        let mut g = lock(&l.out);
        g.want.as_mut().unwrap().segments = Some(oos_hal::dho::seq::Segments { n: 4, interval: 0.0 });
        (g.seg.running, g.seg.run) = (true, 1);
    }
    l.pass();
    for round in 0..3 {
        lock(&l.out).hold = true;
        l.pass();
        assert_eq!(l.stop.stop_seen(), Stop::Unarmed, "STOP {round}");
        lock(&l.out).hold = false;
        l.pass();
        assert_eq!(l.stop.stop_seen(), Stop::Running, "RUN {round}");
    }
}

// Break it catches: a held edit that publishes a new stamp before the first hold pass consuming the completed SINGLE's
// deadline while the takeover stays `waiting` for as long as the screen stays stopped
#[test]
fn a_held_edit_before_the_first_hold_pass_leaves_no_stale_takeover() {
    let _workers = crate::drawpipe::keep_out();
    let mut l = fixture();
    lock(&l.out).want.as_mut().unwrap().single = true;
    l.pass();
    assert_eq!(l.stop.takeover(), Takeover::Waiting);
    {
        let mut g = lock(&l.out);
        (g.hold, g.stamp) = (true, 1);
    }
    l.pass();
    assert_eq!(l.stop.takeover(), Takeover::None, "the request no longer shows the SINGLE");
    assert!(l.batch.single_wait.is_none());
    oos_hal::dho::boot::Clock::sleep_us(&mut l.clock, 3_000_000);
    for _ in 0..3 {
        l.pass();
        assert_eq!(l.stop.takeover(), Takeover::None, "held: nothing stale");
    }
    assert!(!lock(&l.out).status.contains("takeover"));
}

// Break it catches: RUN after a STOP with the settings unchanged, taken while the thread still read the STOP's newest
// frame once more raw, kept the identity of the run before: that frame went into the queue after the release, as the
// first record of the new run. A Clear during that read moves the identity the same way and discards the frame too;
// the read still answers the STOP it was made for. The screen acts as its step does (`Source::hw_hold`, `hw_clear`).
#[test]
fn a_final_read_ended_after_a_run_with_unchanged_settings_or_a_clear_is_not_queued() {
    let _workers = crate::drawpipe::keep_out();
    super::plan::force_prearm(Some(false));
    for clear in [false, true] {
        let mut l = fixture();
        let source = crate::wave::Source::Hw { shared: l.out.clone(), seen: 0 };
        let mut m = Model::default();
        source.hw_hold(&mut m, false, 0, false, false, |_| {});
        l.pass();
        let (s, p) = l.config.current.clone().unwrap();
        source.hw_hold(&mut m, true, 1, false, false, |_| {});
        let old = m.hw_stamp;
        {
            // STOP of a compressed batch: the hold reads its newest frame once more raw (`final_replay`)
            let mut g = lock(&l.out);
            let compressed = Settings { compress: 4, ..s };
            l.armed.retained = Some((compressed.clone(), p, 0, old));
            l.batch.fresh = Some((compressed, p, 1, false, old, None));
            g.queue.clear();
        }
        let acted = std::rc::Rc::new(std::cell::Cell::new(None));
        let (screen, done) = (l.out.clone(), acted.clone());
        l.c2h.during = Some(Box::new(move || {
            if done.get().is_none() {
                let (mut m, source) = (m.clone(), crate::wave::Source::Hw { shared: screen.clone(), seen: 0 });
                match clear {
                    true => source.hw_clear(&mut m),
                    false => _ = source.hw_hold(&mut m, false, 2, false, false, |_| {}),
                }
                done.set(Some(m.hw_stamp));
            }
        }));
        l.pass();
        l.c2h.during = None;
        let new = acted.get().expect("the screen acted during the read");
        let g = lock(&l.out);
        assert_ne!(new, old, "clear {clear}: a new identity published");
        assert_eq!((g.hold, g.stamp), (clear, new), "clear {clear}");
        assert!(g.queue.is_empty(), "clear {clear}: the frame read for the STOP queued after it: {}", g.queue.len());
        assert_eq!(g.final_ack, 1, "clear {clear}: the read answers the STOP it was made for");
    }
    super::plan::force_prearm(None);
}
