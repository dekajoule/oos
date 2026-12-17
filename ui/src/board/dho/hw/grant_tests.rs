// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Grant changes through the real acquisition loop and the simulated unit (ADR 0053). No worker threads or wall clock.

use super::{liverun::SimPort, plan, port::Hw, settings, Loop};
use crate::board::{lock, pipe, HwShared, Shared, Slow};
use crate::drawpipe::ledger::{Charge, Ledger, Owner, Reservation};
use crate::drawpipe::record::Record;
use crate::model::{tscales, Model};
use oos_hal::dho::sim::{unit, Event, Scene, Unit, View};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Grants {
    grant: AtomicU32,
    after_read: AtomicU32,
    caps: Mutex<Vec<u32>>,
    back: Mutex<Vec<Box<dyn std::any::Any + Send>>>,
    /// a delayed reader (`keep`): every buffer fed is charged in `ledger` and stays so until the test lets it go
    keep: AtomicBool,
    ledger: Arc<Ledger>,
    held: Mutex<Vec<Charge>>,
    /// what happens meanwhile, injected into the next `help` (the thread draws while it waits for the workers)
    inject: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// each admission funded from `ledger` (`Ledger::reserve`), declined while its readers' bound is full
    fund: AtomicBool,
    /// the records granted by the reservation each fed batch brought (`fund`)
    fed: Mutex<Vec<u32>>,
    /// each batch fed: the first frame of its range, its frames and the number of its first frame in the buffer
    feeds: Mutex<Vec<(usize, usize, u64)>>,
    /// readers that draw each batch while the next one is read: a batch fed is charged until the next comes
    lag: AtomicBool,
    /// the board's source plan of each admission, armed ahead or not, and the bytes of its records
    sources: Mutex<Vec<(bool, Option<pipe::Source>, u64)>>,
    /// of each admission: armed ahead, and in the place of one armed ahead (`Ask::in_place`)
    places: Mutex<Vec<(bool, bool)>>,
    /// the record of each funded admission (`fund`)
    records: Mutex<Vec<Arc<Record>>>,
    /// the places reserved in `ledger` when each admission was asked: the work before it its target is worked back
    /// from (`Pipe::admit`)
    before: Mutex<Vec<u64>>,
    /// each funded admission's source due this many ns after its admission (0: no target), on a frozen step clock
    /// (`FROZEN`)
    source_left: std::sync::atomic::AtomicU64,
}

/// A step clock that stands still at 1 ns: a record aimed on it has the same time left to its deadlines at every look.
static FROZEN: crate::pacing::Steps = crate::pacing::Steps::new();

impl pipe::Workers for Grants {
    fn accepting(&self) -> bool {
        true
    }
    fn admit(&self, ask: pipe::Ask) -> Option<(u32, pipe::Reservation)> {
        self.caps.lock().unwrap().push(ask.cap);
        self.sources.lock().unwrap().push((ask.ahead, ask.source, ask.bytes));
        self.places.lock().unwrap().push((ask.ahead, ask.in_place));
        self.before.lock().unwrap().push(self.ledger.reserved());
        let n = self.grant.load(Relaxed).min(ask.cap);
        if !self.fund.load(Relaxed) {
            return Some((n, Default::default()));
        }
        let r = if ask.ahead { Some(self.ledger.pending(n)) } else { self.ledger.reserve(n) };
        let left = self.source_left.load(Relaxed);
        let r = r.map(|r| match left {
            0 => r.aim(Record::new((0, 0, 0), None, [0; 5], crate::pacing::steps())),
            _ => {
                FROZEN.set_now(1);
                r.aim(Record::new((0, 0, 0), Some(1), [1 + left, 1 + left, 0, 0, 0], &FROZEN))
            }
        });
        self.records.lock().unwrap().extend(r.as_ref().and_then(|r| r.record().cloned()));
        r.map(|r| (n, pipe::Reservation::new(Box::new(r))))
    }
    fn blocked(&self) {
        self.ledger.block();
    }
    fn lent(&self) -> usize {
        self.ledger.charged(Owner::Samples)
    }
    fn take_buffer(&self) -> Option<Box<dyn std::any::Any + Send>> {
        self.back.lock().unwrap().pop()
    }
    fn feed(&self, feed: pipe::Feed) {
        self.feeds.lock().unwrap().push((feed.first, feed.frames, feed.seq0));
        // drawn at once: its buffer goes back with the charge reserved for it
        let reserved = feed.reservation.into_any().and_then(|r| r.downcast::<Reservation>().ok());
        if let Some(r) = reserved {
            self.fed.lock().unwrap().push(r.granted());
            r.unused();
        }
        let mut held = self.held.lock().unwrap();
        if self.lag.load(Relaxed) {
            held.drain(..).for_each(Charge::release);
        }
        if self.keep.load(Relaxed) || self.lag.load(Relaxed) {
            held.extend(self.ledger.charge(Owner::Samples));
        }
        drop(held);
        self.back.lock().unwrap().push(feed.raw.into_any());
    }
    fn help(&self, _: &mut pipe::Helper) -> bool {
        if let Some(event) = self.inject.lock().unwrap().take() {
            event();
        }
        false
    }
    fn help_done(&self, _: &mut pipe::Helper) {
        let next = self.after_read.swap(0, Relaxed);
        if next > 0 {
            self.grant.store(next, Relaxed);
        }
    }
}

struct Run {
    l: Loop<SimPort>,
    u: Rc<RefCell<Unit>>,
    workers: &'static Grants,
    _stand_in: pipe::StandIn,
}

impl Run {
    fn new(grant: u32) -> Self {
        Self::with_period(grant, 1_000_000_000)
    }

    /// `new` with a trigger every `period_fs`.
    fn with_period(grant: u32, period_fs: i128) -> Self {
        Self::with_model(grant, period_fs, |_| {})
    }

    /// `with_period` with CH1 alone at 5 ns/div, then `f`.
    fn with_model(grant: u32, period_fs: i128, f: impl FnOnce(&mut Model)) -> Self {
        Self::with_scene(grant, (1_000_000_000, period_fs), f, Box::new(|_, _| 0.0))
    }

    /// `with_model` with the first trigger at `first_fs` and the signal `volts` (channel, seconds).
    fn with_scene(
        grant: u32,
        (first_fs, period_fs): (i128, i128),
        f: impl FnOnce(&mut Model),
        volts: Box<dyn Fn(usize, f64) -> f64>,
    ) -> Self {
        let mut m = Model { tscale: tscales().iter().position(|&t| t == 5e-9).unwrap(), ..Default::default() };
        for (c, ch) in m.ch.iter_mut().enumerate() {
            ch.on = c == 0;
        }
        f(&mut m);
        let want = settings(&m, false);
        let p = oos_hal::dho::seq::record_geometry(&want).unwrap();
        let scene = Scene {
            volts,
            la: want.la.is_some().then(|| Box::new(|_| 0x1234u16) as Box<dyn Fn(f64) -> u16>),
            first_fs,
            period_fs: Some(period_fs),
            auto_fs: None,
            view: View {
                cal: std::array::from_fn(|c| (want.ch[c].scale, want.ch[c].offset)),
                dot_fs: p.dot_fs as i128,
                pre: p.pre,
                post: p.post,
            },
        };
        let (u, bar, c2h, clock) = unit(scene);
        let hw = Hw { bar, c2h, clock, afe: None, lines: Default::default(), port: SimPort(None) };
        let out: HwShared = Arc::new(Mutex::new(Shared { want: Some(want.clone()), ..Default::default() }));
        let workers = Box::leak(Box::new(Grants::default()));
        workers.grant.store(grant, Relaxed);
        // room for the newest record of each batch, funded with it (the tests declare `Samples` as they need it)
        workers.ledger.declare(Owner::Retained, 64);
        let stand_in = pipe::stand_in(workers);
        plan::force_prearm(Some(true));
        let mut l = Loop::new(hw, want.mask, false, "/nonexistent".into(), out);
        // Invented calibration permits a later ADC-mode change without files from a unit.
        let adc =
            oos_hal::dho::madeup::payloads([0; 4]).into_iter().find(|(name, _)| *name == "cal_adc.hex").unwrap().1;
        l.cal_adc = Some(oos_hal::dho::adc::CalAdc::from_payload(adc).unwrap());
        Self { l, u, workers, _stand_in: stand_in }
    }

    fn pass(&mut self, current: u32, next: u32) {
        self.u.borrow_mut().trace.clear();
        self.l.pass();
        let (b, _, count, _, _, _) = self.l.batch.fresh.as_ref().expect("batch read");
        assert_eq!((b.frames, *count), (current, current), "read the batch that was armed");
        assert_eq!(self.l.armed.as_ref().map(|a| a.0.frames), Some(next), "successor plan");
        let u = self.u.borrow();
        let played = u
            .trace
            .iter()
            .filter_map(|e| match e {
                Event::Played { first, last, .. } => Some(last - first + 1),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(played, vec![current], "hardware read-out count");
        let last = u.trace.iter().rev().find_map(|e| match e {
            Event::Write { off: 0x4018, v, .. } => Some(*v),
            _ => None,
        });
        assert_eq!(last, Some(next - 1), "successor count reaches the hardware");
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        plan::force_prearm(None);
    }
}

#[test]
fn prearm_grants_grow_and_shrink_without_changing_the_armed_batch() {
    let mut r = Run::new(5);
    r.pass(5, 5);
    let cap = r.workers.caps.lock().unwrap()[0];
    for (grant, current, next) in [(190, 5, 190), (15, 190, 15), (198, 15, 198), (1, 198, 5), (u32::MAX, 5, cap)] {
        r.workers.grant.store(grant, Relaxed);
        r.pass(current, next);
    }
    assert!(r.workers.caps.lock().unwrap().iter().all(|&c| c == cap), "grant always sees the uncapped plan");
    assert_eq!(r.l.config.configs, 1, "grant changes do not reconfigure the unit");
}

#[test]
fn prearm_refreshes_the_grant_after_readout() {
    let mut r = Run::new(5);
    r.workers.after_read.store(190, Relaxed);
    r.pass(5, 190);
    r.workers.after_read.store(15, Relaxed);
    r.pass(190, 15);
}

#[test]
fn run_after_stop_uses_the_current_grant() {
    let mut r = Run::new(5);
    r.pass(5, 5);
    lock(&r.l.out).hold = true;
    r.l.pass();
    assert!(!r.l.armed.is_some(), "STOP disarms the successor");
    r.workers.grant.store(190, Relaxed);
    lock(&r.l.out).hold = false;
    r.pass(190, 190);
}

#[test]
fn settings_changes_replace_the_armed_batch_and_its_grant_cap() {
    let mut r = Run::new(190);
    r.pass(190, 190);
    {
        let mut g = lock(&r.l.out);
        let s = g.want.as_mut().unwrap();
        s.tdiv = 1e-6;
        s.mask = 0xb;
    }
    r.workers.grant.store(15, Relaxed);
    r.pass(15, 15);
    assert_eq!(r.l.config.configs, 2);
    assert_eq!(r.l.armed.as_ref().unwrap().0.mask, 0xb);
    let caps = r.workers.caps.lock().unwrap();
    assert!(caps.last().unwrap() < &caps[0], "new settings supply the new uncapped plan");
}

/// The line logged while a RUN waits for one buffer of the stopped run.
const WAITS: &str = "RUN waits for the stopped run: 1 read-out buffer still in use";

impl Run {
    /// A batch whose buffer a delayed reader keeps, then STOP, then RUN (in roll with `roll`): the first pass of the
    /// RUN, which waits. Returns the frames read before it.
    fn stop_with_a_buffer_held(&mut self, roll: bool) -> u64 {
        self.workers.ledger.declare(Owner::Samples, 2);
        self.workers.keep.store(true, Relaxed);
        self.pass(5, 5);
        lock(&self.l.out).hold = true;
        self.l.pass();
        {
            let mut g = lock(&self.l.out);
            g.hold = false;
            if roll {
                g.slow = Slow::Roll;
            }
        }
        let read = self.l.n;
        self.l.pass();
        read
    }

    /// `n` passes that neither arm nor stream: no register is written.
    fn passes_wait(&mut self, n: usize, read: u64) {
        self.u.borrow_mut().trace.clear();
        for _ in 0..n {
            self.l.pass();
        }
        let wrote = self.u.borrow().trace.iter().any(|e| matches!(e, Event::Write { .. }));
        assert!(!wrote && self.l.n == read && self.l.stop.paused, "acquired while a buffer of the stopped run is held");
    }
}

/// A STOP while a reader still holds the last batch's buffer: RUN waits and says so once a STOP, until the release;
/// a release that fails keeps it waiting (ADR 0098).
#[test]
fn run_after_stop_waits_until_every_buffer_is_released() {
    for fails in [false, true] {
        let mut r = Run::new(5);
        let read = r.stop_with_a_buffer_held(false);
        r.passes_wait(3, read);
        assert_eq!(lock(&r.l.out).status, WAITS);
        lock(&r.l.out).status.clear();
        r.passes_wait(2, read);
        assert_eq!(lock(&r.l.out).status, "", "reported once a STOP");
        // STOP again while RUN waits: the next RUN reports its own wait
        lock(&r.l.out).hold = true;
        r.l.pass();
        lock(&r.l.out).hold = false;
        r.passes_wait(1, read);
        assert_eq!(lock(&r.l.out).status, WAITS);
        let held: Vec<Charge> = r.workers.held.lock().unwrap().drain(..).collect();
        if fails {
            held.into_iter().for_each(Charge::fail);
            r.passes_wait(3, read);
        } else {
            held.into_iter().for_each(Charge::release);
            r.pass(5, 5);
            assert!(!r.l.stop.paused && r.l.n > read && lock(&r.l.out).status.is_empty(), "started, the line cleared");
        }
    }
}

// Break it catches: a STOP while a RUN waits at the start gate (arming still paused from the STOP before) read as
// running, in normal mode and in roll
#[test]
fn a_stop_while_run_waits_at_the_start_gate_is_not_running() {
    use crate::board::policy::capture::Stop;
    for roll in [false, true] {
        let mut r = Run::new(5);
        let read = r.stop_with_a_buffer_held(roll);
        r.passes_wait(1, read);
        assert_eq!(r.l.stop.stop_seen(), Stop::Running, "roll {roll}: the RUN was taken");
        lock(&r.l.out).hold = true;
        r.l.pass();
        assert_eq!(r.l.stop.stop_seen(), Stop::Unarmed, "roll {roll}: nothing armed since the STOP before");
    }
}

/// The wait holds when the RUN after the STOP is in roll mode too, which does not go through the batches.
#[test]
fn roll_after_stop_waits_until_every_buffer_is_released() {
    let mut r = Run::new(5);
    let read = r.stop_with_a_buffer_held(true);
    r.passes_wait(3, read);
    r.workers.held.lock().unwrap().drain(..).for_each(Charge::release);
    r.u.borrow_mut().trace.clear();
    r.l.pass();
    assert!(r.u.borrow().trace.iter().any(|e| matches!(e, Event::Write { .. })), "roll starts after the release");
}

// Break it catches: a wait for the stopped run that only a STOP cuts, or none: a new request or a view read in STOP
// waits out the whole pass (200 ms) instead of one look. The request comes while the thread waits (from its first
// help), not between passes; `plan::wait_for_workers` looks every 250 us.
#[test]
fn a_request_during_the_start_wait_ends_it_within_one_look() {
    use oos_hal::dho::boot::Clock;
    for request in ["STOP", "new request", "view read in STOP"] {
        let mut r = Run::new(5);
        let read = r.stop_with_a_buffer_held(false);
        let out = r.l.out.clone();
        *r.workers.inject.lock().unwrap() = Some(Box::new(move || {
            let mut g = lock(&out);
            match request {
                "STOP" => g.hold = true,
                "new request" => g.stamp += 1,
                _ => g.stop_view = Some((1e-6, 0.0)),
            }
        }));
        r.u.borrow_mut().trace.clear();
        let t0 = r.l.clock.now_us();
        r.l.pass();
        let spent = r.l.clock.now_us() - t0;
        assert!(spent <= 250, "{}: the wait went on for {} us", request, spent);
        let wrote = r.u.borrow().trace.iter().any(|e| matches!(e, Event::Write { .. }));
        assert!(!wrote && r.l.n == read && r.l.stop.paused, "{}: armed", request);
    }
}

/// A wait logged, a second STOP, the buffer back during it: the next RUN starts at once and clears the old line.
#[test]
fn a_start_clears_the_line_of_a_wait_before_an_earlier_stop() {
    let mut r = Run::new(5);
    let read = r.stop_with_a_buffer_held(false);
    assert_eq!(lock(&r.l.out).status, WAITS);
    lock(&r.l.out).hold = true;
    r.l.pass();
    r.workers.held.lock().unwrap().drain(..).for_each(Charge::release);
    r.l.pass();
    lock(&r.l.out).hold = false;
    r.pass(5, 5);
    assert!(r.l.n > read && lock(&r.l.out).status.is_empty(), "started, the line of the earlier wait cleared");
}

/// The hardware read-out counts of the last pass: (played, registers written).
fn arms(u: &Rc<RefCell<Unit>>) -> (Vec<u32>, bool) {
    let u = u.borrow();
    let played = u.trace.iter().filter_map(|e| match e {
        Event::Played { first, last, .. } => Some(last - first + 1),
        _ => None,
    });
    (played.collect(), u.trace.iter().any(|e| matches!(e, Event::Write { .. })))
}

/// The frames the hardware read-out of the last pass played, as (first, last).
fn plays(u: &Rc<RefCell<Unit>>) -> Vec<(u32, u32)> {
    let u = u.borrow();
    let played = u.trace.iter().filter_map(|e| match e {
        Event::Played { first, last, .. } => Some((*first, *last)),
        _ => None,
    });
    played.collect()
}

// Break it catches (records a second at 4 ch 10 us/div: 703 used against the fork's 880): the frames 0 and 1 of a long
// batch, which the board leaves out unseen (issue #5), played and carried over the link all the same, 1.9 ms of the
// step there; or the same for a short batch, whose frames 0 and 1 the edge checks of issue #220 need; or the frames
// after them mis-numbered, so the workers draw the frames the board left out and leave out those it kept.
#[test]
fn a_long_batch_is_played_after_the_frames_left_out_unseen_and_numbered_as_before() {
    // the read leaves out what the board's rule of issue #5 leaves out unseen: frames 0 and 1 of more than four
    assert_eq!(oos_hal::dho::seq::UNREAD_OVER as usize, plan::FRAME0_CHECK_MAX_FRAMES);
    assert_eq!(oos_hal::dho::seq::UNREAD_LEAD, 2);
    // with the rule of #5 for every long batch (`acq.frame0 = drop`): the checks of ADR 0118 read frames 0 and 1
    plan::force_frame0_steady(Some(false));
    for grant in [5u32, 8, 21] {
        plan::force_read_lead(Some(true));
        let mut r = Run::new(grant);
        r.workers.fund.store(true, Relaxed);
        r.workers.ledger.declare(Owner::Samples, 2);
        let c: &'static pipe::Counters = Box::leak(Box::default());
        r.l.batch.counters = c;
        r.u.borrow_mut().trace.clear();
        r.l.pass();
        let lead = oos_hal::dho::seq::UNREAD_LEAD;
        assert_eq!(plays(&r.u), vec![(lead, grant - 1)], "{} frames: played from frame {}", grant, lead);
        let (_, _, count, ..) = r.l.batch.fresh.clone().expect("batch read");
        assert_eq!(count, grant, "the count is of the frames recorded");
        // frames 0 and 1 are acquired and left out, as when they were read: the others reach the workers
        let (acquired, by_cause) = (c.read().0, c.by_cause().1);
        assert_eq!((acquired, by_cause), (grant as u64, lead as u64), "{} frames: two left out", grant);
        let feed = r.workers.feeds.lock().unwrap().last().cloned().expect("fed");
        // the buffer holds the frames after them, the newest of which the screen takes (these workers admit none)
        let held = (grant - lead) as usize;
        assert_eq!(feed, (0, held - 1, (grant as usize + 1 - held) as u64), "{} frames: first, end, seq0", grant);
    }
    // a batch of one is read whole
    let mut r = Run::with_period(10, 32_000_000_000_000);
    r.workers.fund.store(true, Relaxed);
    r.workers.ledger.declare(Owner::Samples, 2);
    r.l.pass();
    r.u.borrow_mut().trace.clear();
    r.l.pass();
    assert_eq!(plays(&r.u), vec![(0, 0)], "a batch of one is played whole");
    // off by default (ADR 0010): the whole batch is played until `acq.read_lead = on`
    plan::force_read_lead(None);
    let mut r = Run::new(5);
    r.u.borrow_mut().trace.clear();
    r.l.pass();
    assert_eq!(plays(&r.u), vec![(0, 4)], "acq.read_lead is off by default");
    plan::force_frame0_steady(None);
}

// Break it catches (`acq.frame0 = steady`, ADR 0118): frames 0 and 1 of a long batch still left out unseen once its
// settings stand (65 of 777 records a second at 4 ch 10 us/div, 56 of 445 at 1 ch 100 us/div on the DHO924S,
// 2026-12-10, where the fork keeps them); kept in the first batch after a change, which the rule of #5 is for; or the
// switch changing a batch while it is off.
#[test]
fn a_long_batch_whose_settings_stand_gives_frames_0_and_1_to_the_workers_with_acq_frame0_steady() {
    // a square rising through 0 V at every trigger instant (100 kHz, a trigger every 50 us), the trigger at 0 V
    let square = || -> Box<dyn Fn(usize, f64) -> f64> {
        Box::new(|_, t| 0.5 * (2.0 * std::f64::consts::PI * 1e5 * t).sin().signum())
    };
    let first_and_left = |steady: bool| {
        plan::force_frame0_steady(Some(steady));
        let period = 50_000_000_000;
        let mut r = Run::with_scene(8, (period, period), |m| m.trig_level = 0.0, square());
        r.workers.fund.store(true, Relaxed);
        r.workers.ledger.declare(Owner::Samples, 2);
        let c: &'static pipe::Counters = Box::leak(Box::default());
        r.l.batch.counters = c;
        let mut seen = Vec::new();
        for _ in 0..3 {
            let before = c.by_cause().0[2];
            r.l.pass();
            let feed = r.workers.feeds.lock().unwrap().last().cloned().expect("fed");
            seen.push((feed.0, c.by_cause().0[2] - before));
        }
        plan::force_frame0_steady(None);
        seen
    };
    // off (the default): every batch leaves frames 0 and 1 out unseen
    assert_eq!(first_and_left(false), vec![(2, 2); 3], "acq.frame0 off: frames 0 and 1 of every batch left out");
    // on: the first batch of the settings as before, then both kept, their edges at the trigger point
    assert_eq!(first_and_left(true), vec![(2, 2), (0, 0), (0, 0)], "acq.frame0 = steady");
    // a flat signal: the edge checks find no edge, both left out as before
    plan::force_frame0_steady(Some(true));
    let mut r = Run::with_scene(8, (50_000_000_000, 50_000_000_000), |m| m.trig_level = 0.0, Box::new(|_, _| 0.0));
    r.workers.fund.store(true, Relaxed);
    r.workers.ledger.declare(Owner::Samples, 2);
    for _ in 0..3 {
        r.l.pass();
        assert_eq!(r.workers.feeds.lock().unwrap().last().map(|f| f.0), Some(2), "off the trigger: left out");
    }
    plan::force_frame0_steady(None);
}

// Break it catches (ADR 0118): the bound of the default (`plan::STEADY_MOST`, 128 frames) off by one, or not applied,
// so a batch of 129 frames keeps frames 0 and 1 (the long batches of 1 ch 5 ns/div read as with acq.frame0 = drop).
#[test]
fn by_default_a_batch_of_128_frames_keeps_frames_0_and_1_and_one_of_129_leaves_them_out() {
    plan::force_frame0_steady(None);
    for (grant, first) in [(128u32, 0usize), (129, 2)] {
        let period = 50_000_000_000;
        let square: Box<dyn Fn(usize, f64) -> f64> =
            Box::new(|_, t| 0.5 * (2.0 * std::f64::consts::PI * 1e5 * t).sin().signum());
        let mut r = Run::with_scene(grant, (period, period), |m| m.trig_level = 0.0, square);
        r.workers.fund.store(true, Relaxed);
        r.workers.ledger.declare(Owner::Samples, 2);
        let mut seen = Vec::new();
        for _ in 0..3 {
            r.l.pass();
            let (count, feed) =
                (r.l.batch.fresh.as_ref().map(|f| f.2), r.workers.feeds.lock().unwrap().last().cloned());
            seen.push((count, feed.map(|f| f.0)));
        }
        let want = vec![(Some(grant), Some(2)), (Some(grant), Some(first)), (Some(grant), Some(first))];
        assert_eq!(seen, want, "{} frames: the count and the first frame the workers take", grant);
    }
}

// Break it catches (ADR 0088 decision 2; draw-pipeline plan, step 3b): a fresh batch armed although the workers'
// ledger refused its charge (it would be read and left out for want of a buffer); an opportunity given up uncounted;
// or a source that stays unarmed once a buffer is back.
#[test]
fn a_withheld_charge_gives_zero_arms() {
    // the readers' buffer, and the newest record's place in the queue (draw-pipeline plan, step 3b, `whole_path_fits`)
    for owner in [Owner::Samples, Owner::Retained] {
        let mut r = Run::new(5);
        plan::force_prearm(Some(false));
        r.workers.fund.store(true, Relaxed);
        // one buffer for the readers; two places in the queue, one of them its record the screen has not taken
        r.workers.ledger.declare(Owner::Samples, 1);
        r.workers.ledger.declare(Owner::Retained, 2);
        r.u.borrow_mut().trace.clear();
        r.l.pass();
        assert_eq!(arms(&r.u).0, vec![5]);
        let ledger = &r.workers.ledger;
        assert_eq!(
            (ledger.admissions(), ledger.charged(Owner::Samples), ledger.charged(Owner::Retained)),
            ((0, 0), 0, 1)
        );
        // the owner's last place held elsewhere: the pass waits its bound, arms nothing and counts the opportunity
        let held = ledger.charge(owner).expect("room");
        r.u.borrow_mut().trace.clear();
        let read = r.l.n;
        r.l.pass();
        assert_eq!((arms(&r.u), r.l.n), ((vec![], false), read), "{:?}: armed without a funded admission", owner);
        let ledger = &r.workers.ledger;
        assert_eq!(
            (ledger.admissions(), ledger.charged(Owner::Samples) + ledger.charged(Owner::Retained)),
            ((1, 0), 2)
        );
        // back: the next pass arms and reads
        held.release();
        r.u.borrow_mut().trace.clear();
        r.l.pass();
        assert_eq!(arms(&r.u).0, vec![5]);
        assert_eq!(r.workers.ledger.failed(), 0);
    }
}

// Break it catches (unit acceptance of #912, 1ch-1us 24 % fewer records a second): a batch armed ahead only when the
// readers are already done with the one before, so arm and fill no longer overlap their drawing; or its read not held
// while they still hold every buffer. The successor is armed with the batch just read, funded before its read.
#[test]
fn a_batch_armed_ahead_is_funded_before_its_read() {
    let mut r = Run::new(5);
    r.workers.fund.store(true, Relaxed);
    r.workers.ledger.declare(Owner::Samples, 1);
    r.u.borrow_mut().trace.clear();
    r.l.pass();
    assert_eq!(arms(&r.u).0, vec![5]);
    assert!(r.l.armed.is_some(), "armed ahead with the batch just read");
    // a reader holds the one buffer: the batch armed ahead is not read and stays armed
    let held = r.workers.ledger.charge(Owner::Samples).expect("room");
    r.u.borrow_mut().trace.clear();
    let read = r.l.n;
    r.l.pass();
    assert_eq!((arms(&r.u), r.l.n, r.l.armed.is_some()), ((vec![], false), read, true), "read unfunded");
    assert_eq!(r.workers.ledger.admissions(), (1, 0));
    held.release();
    r.pass(5, 5);
    assert_eq!((r.workers.fed.lock().unwrap().clone(), r.workers.ledger.admissions()), (vec![5, 5], (1, 0)));
}

// Break it catches (unit acceptance of #912): under steady dense CH1 load, with readers that draw each batch while the
// next is read (the pool's two reader places in use), a prearm declined because the batch before still holds its
// place, or a successor shortened by a backlog the reader places already bound: its read is funded while the batch
// fed before it is still with the readers (one charge held), at most two grants in flight. As on main
// before the ledger: every pass reads the batch armed ahead and arms the next, at the full grant.
#[test]
fn prearm_overlaps_the_drawing_of_the_batch_before() {
    let mut r = Run::new(190);
    r.workers.fund.store(true, Relaxed);
    r.workers.lag.store(true, Relaxed);
    r.workers.ledger.declare(Owner::Samples, 2);
    for _ in 0..8 {
        r.pass(190, 190);
        assert_eq!(r.workers.ledger.charged(Owner::Samples), 1, "the batch before still with its readers");
    }
    assert_eq!(*r.workers.fed.lock().unwrap(), vec![190; 8]);
    assert_eq!((r.workers.ledger.admissions(), r.workers.ledger.failed()), ((0, 0), 0));
}

// Break it catches (review of #912): the successor's admission at prearm taking the place of the admission of the batch
// being read, so that batch's reservation would be cancelled and the successor's fed with it. The order in a pass:
// `Armed::consumed` hands the read batch's reservation to `BatchRun::reserved` before `BatchRun::take` arms ahead.
#[test]
fn a_prearm_keeps_the_reservation_of_the_batch_being_read() {
    let mut r = Run::new(5);
    r.workers.fund.store(true, Relaxed);
    r.workers.ledger.declare(Owner::Samples, 2);
    // admitted with 5 before the arm, its successor with 190 before the prearm
    r.workers.after_read.store(190, Relaxed);
    r.pass(5, 190);
    assert_eq!(*r.workers.fed.lock().unwrap(), vec![5], "the read batch fed with its own reservation");
    // the successor's is funded before its read
    assert_eq!((r.workers.ledger.admissions(), r.workers.ledger.charged(Owner::Samples)), ((0, 0), 0));
    r.pass(190, 190);
    assert_eq!(*r.workers.fed.lock().unwrap(), vec![5, 190], "the batch armed ahead fed with the prearm's");
    assert_eq!(r.workers.ledger.admissions(), (0, 0), "nothing cancelled");
}

// Break it catches (review of #912): a pass the workers did not fund losing the batch the pass before read, so a STOP
// during its wait found nothing to read again and kept the compressed pairs instead of the raw newest record.
#[test]
fn an_unfunded_pass_keeps_the_last_batch_for_the_stop_replay() {
    // the way back, `acq.flow = off` (ADR 0122): live compression arms none ahead
    let _flow = Flow;
    plan::force_flow(Some(false));
    let mut r = Run::new(5);
    lock(&r.l.out).want.as_mut().unwrap().compress = 4;
    r.workers.fund.store(true, Relaxed);
    r.workers.keep.store(true, Relaxed);
    r.workers.ledger.declare(Owner::Samples, 2);
    // two batches read, nothing armed ahead (live compression arms none: a batch armed ahead would write the ring a
    // STOP reads again, `plan::prearm_keeps_replay`); their readers hold both charges
    r.l.pass();
    r.l.pass();
    assert!(!r.l.armed.is_some() && r.l.batch.fresh.is_some());
    assert_eq!(r.workers.ledger.charged(Owner::Samples), 2);
    // STOP during the wait of the next pass, which arms and reads nothing
    let out = r.l.out.clone();
    *r.workers.inject.lock().unwrap() = Some(Box::new(move || lock(&out).hold = true));
    let read = r.l.n;
    r.l.pass();
    assert_eq!((r.l.n, r.workers.ledger.charged(Owner::Samples)), (read, 2), "armed or read without funding");
    assert!(r.l.batch.fresh.is_some(), "the last batch read is still the one a STOP reads again");
    // the STOP reads the newest record of that batch again, raw
    lock(&r.l.out).queue.clear();
    r.l.pass();
    let g = lock(&r.l.out);
    assert!(g.frame.reread && g.queue.iter().any(|f| f.reread), "STOP kept the compressed pairs");
}

// Break it catches (review of #921; #998): the board's source plan taking a record as long as the screen (a fixed
// depth holds far more: 1 M points at 1 us/div are some 80 screens), a fill planned into the source time (the fill
// ends at the source's deadline now, so a planned 25 ms put every batch a step later than its slot), or the read
// left out of it.
#[test]
fn the_source_plan_follows_the_record_and_the_read() {
    let prep = |tdiv: f64, depth| oos_hal::dho::hz::prep(1, oos_hal::dho::seq::tdiv_fs(tdiv), depth, 0);
    let (deep, auto) = (prep(1e-6, 1_000_000), prep(5e-6, 0));
    let ns = plan::record_ns(&deep);
    assert_eq!(ns, (deep.memsel as f64 * 1e9 / deep.rate as f64) as u64);
    assert!(ns >= 50 * 10_000, "1 M points at 1 us/div: {} ns, not the screen's 10 us", ns);
    assert_eq!(plan::source(&deep, 3_000), pipe::Source { record_ns: ns, read_ns: 3_000_000 });
    let short = plan::source(&auto, 2_000);
    assert_eq!(short.ns(), short.record_ns + 2_000_000, "{:?}", short);
    // an aimed batch's admission is told the step held for its picture as well
    let held = plan::held_source(&auto, 2_000);
    assert_eq!(held, pipe::Source { read_ns: 2_000_000 + plan::held_ns(), ..short });
    assert!(plan::held_ns() >= crate::pacing::period_ns(), "a whole step");
}

// Break it catches: an admission without the board's source plan or the bytes of its records (armed ahead or fresh,
// both with the configured record), or one with those of another record.
#[test]
fn every_admission_brings_the_plan_of_its_record() {
    let mut r = Run::new(5);
    r.pass(5, 5);
    lock(&r.l.out).hold = true;
    r.l.pass();
    lock(&r.l.out).hold = false;
    r.pass(5, 5);
    let p = r.l.config.current.as_ref().map(|(_, p)| *p).expect("configured");
    let sources = r.workers.sources.lock().unwrap().clone();
    let (b, ..) = r.l.batch.fresh.clone().expect("read");
    let known = (Some(plan::held_source(&p, plan::ReadCost::COLD_US)), oos_hal::dho::seq::frame_bytes(&b, &p) as u64);
    assert!(known.1 > 0);
    let ahead: Vec<_> = sources.iter().map(|&(ahead, s, bytes)| (ahead, (s, bytes))).collect();
    assert_eq!(ahead, [(false, known), (true, known), (false, known), (true, known)], "first, prearm, RUN, prearm");
}

// Break it catches (draw-pipeline plan, step 3c: the fresh arm's backlog rule under live compression): a fresh arm of a
// record the board arms none ahead for (live compression, arming ahead off) asked as an ordinary fresh arm, whose grant
// subtracts the batch fed just before it; or a fresh arm where a prearm follows (the first of a run) asked in place.
#[test]
fn a_fresh_arm_without_arming_ahead_asks_in_the_place_of_one() {
    // `acq.flow = off` (ADR 0122): live compression arms none ahead
    let _flow = Flow;
    plan::force_flow(Some(false));
    for (compress, prearm) in [(4, true), (1, false), (1, true)] {
        let mut r = Run::new(5);
        lock(&r.l.out).want.as_mut().unwrap().compress = compress;
        plan::force_prearm(Some(prearm));
        for _ in 0..3 {
            r.l.pass();
        }
        let places = r.workers.places.lock().unwrap().clone();
        let fresh = places.iter().filter(|p| !p.0).map(|p| p.1).collect::<Vec<_>>();
        let want = compress > 1 || !prearm;
        assert!(!fresh.is_empty() && fresh.iter().all(|&p| p == want), "{} {}: {:?}", compress, prearm, places);
        assert!(places.iter().all(|p| !(p.0 && p.1)), "a prearm is never in place");
        assert_eq!(places.iter().any(|p| p.0), !want, "{} {}: armed ahead only where it can be", compress, prearm);
    }
    plan::force_prearm(None);
}

// Break it catches (review of #926): a fresh arm's admission planned with the nominal record of its settings
// (`seq::record_geometry`) instead of the configured one. With the LA and an analog channel shown the rate is half
// (`la::prep`, the points the same): the grant took records half as long as they are, aimed at steps too early and
// planned the fill after the wrong record.
#[test]
fn a_fresh_admission_with_the_la_plans_the_configured_record() {
    let mut r = Run::with_model(5, 1_000_000_000, |m| m.la.on = true);
    plan::force_prearm(Some(false));
    r.l.pass();
    r.l.pass();
    let (s, p) = r.l.config.current.clone().expect("configured");
    assert!(s.la.as_ref().is_some_and(|l| l.analog_shown), "the LA with CH1 shown");
    let nominal = oos_hal::dho::seq::record_geometry(&s).unwrap();
    assert_eq!((p.memsel, p.rate * 2), (nominal.memsel, nominal.rate), "the configured record at half the rate");
    let cold = plan::ReadCost::COLD_US;
    assert_eq!(plan::source(&p, cold).record_ns, 2 * plan::source(&nominal, cold).record_ns);
    let (b, ..) = r.l.batch.fresh.clone().expect("read");
    let known = (false, Some(plan::held_source(&p, cold)), oos_hal::dho::seq::frame_bytes(&b, &p) as u64);
    assert_eq!(*r.workers.sources.lock().unwrap(), [known, known], "two fresh admissions of the configured record");
}

// Break it catches (draw-pipeline plan, step 3b, `whole_path_fits`: ten armed, one read; the HAL host case
// `without_work_the_wait_is_unchanged`): a batch granted ten whose ring holds one record at its read sealed as ten, its
// nine empty places kept reserved, cancelled or counted as left out, or its one record lost.
#[test]
fn ten_armed_and_one_read_seal_one_and_give_nine_places_back() {
    // a trigger every 32 ms: the fill (25 ms after the first) ends with one of the ten places filled
    let mut r = Run::with_period(10, 32_000_000_000_000);
    plan::force_prearm(Some(false));
    let c: &'static pipe::Counters = Box::leak(Box::default());
    r.l.batch.counters = c;
    r.workers.fund.store(true, Relaxed);
    r.workers.ledger.declare(Owner::Samples, 2);
    // the first batch after the settings is left out by the board's own rule (`first_of_settings`): the second
    r.l.pass();
    let (acquired, excluded) = (c.read().0, c.by_cause().1);
    r.u.borrow_mut().trace.clear();
    r.l.pass();
    // the arm's frame count, the first write of 0x4018
    let armed = r.u.borrow().trace.iter().find_map(|e| match e {
        Event::Write { off: 0x4018, v, .. } => Some(*v + 1),
        _ => None,
    });
    assert_eq!((armed, arms(&r.u).0), (Some(10), vec![1]), "ten armed, one read");
    let record = r.workers.records.lock().unwrap()[1].clone();
    assert_eq!(record.members(), Some((0..1, 10)), "sealed: one member of ten places");
    assert_eq!((c.read().0 - acquired, c.by_cause().1 - excluded), (1, 0), "one acquired, nothing left out");
    assert_eq!(lock(&r.l.out).queued(), 1, "the one record on its way, through the queue");
    let ledger = &r.workers.ledger;
    assert_eq!((ledger.reserved(), ledger.admissions(), ledger.charged(Owner::Samples)), (0, (0, 0), 0));
}

// Break it catches (draw-pipeline plan, step 3b, `whole_path_fits`, ten armed and one read, with arming ahead): the
// successor armed ahead while the batch just read still holds its nine empty places, so its target and deadlines are
// frozen behind work that will never come (a five-record successor at 100 us a record aimed at step 12, not 11).
#[test]
fn a_successor_armed_ahead_sees_the_places_the_seal_gave_back() {
    let mut r = Run::with_period(10, 32_000_000_000_000);
    let c: &'static pipe::Counters = Box::leak(Box::default());
    r.l.batch.counters = c;
    r.workers.fund.store(true, Relaxed);
    r.workers.ledger.declare(Owner::Samples, 2);
    // the first batch after the settings (left out by the board's own rule), its successor armed ahead with ten
    r.l.pass();
    r.u.borrow_mut().trace.clear();
    r.l.pass();
    assert_eq!(arms(&r.u).0, vec![1], "one of ten read");
    assert_eq!(r.workers.records.lock().unwrap()[1].members(), Some((0..1, 10)));
    // the next successor asked with the one member still reserved (it is not fed yet), not the ten places
    let (sources, before) = (r.workers.sources.lock().unwrap().clone(), r.workers.before.lock().unwrap().clone());
    assert_eq!((sources.len(), sources[2].0, before[2]), (3, true, 1), "{:?}", before);
}

// Break it catches: a batch granted ten that read two records, both off the trigger point (the flat signal never
// crosses the level), fed to the workers with nothing in their range: its reservation lent with it instead of given
// back unused, its places kept reserved, or its records counted otherwise than as filtered.
#[test]
fn two_read_off_the_trigger_point_give_their_reservation_back_unfed() {
    // a trigger every 20 ms: the fill (25 ms after the first) ends with two of the ten places filled
    let mut r = Run::with_period(10, 20_000_000_000_000);
    plan::force_prearm(Some(false));
    let c: &'static pipe::Counters = Box::leak(Box::default());
    r.l.batch.counters = c;
    r.workers.fund.store(true, Relaxed);
    r.workers.ledger.declare(Owner::Samples, 2);
    for _ in 0..3 {
        r.l.pass();
    }
    assert_eq!(r.l.batch.fresh.as_ref().map(|f| (f.0.frames, f.2)), Some((10, 2)), "ten armed, two read");
    let records = r.workers.records.lock().unwrap().clone();
    assert_eq!(records.last().and_then(|r| r.members()), Some((0..2, 10)), "sealed: two members of ten places");
    assert!(r.workers.fed.lock().unwrap().is_empty(), "never fed");
    let filtered = c.by_cause().0[pipe::Cause::Filtered as usize];
    assert_eq!((filtered, c.read().0), (c.read().2, filtered), "every record read filtered: {:?}", c.by_cause());
    let ledger = &r.workers.ledger;
    assert_eq!((ledger.reserved(), ledger.admissions(), ledger.charged(Owner::Samples)), (0, (0, 0), 0));
}

// Break it catches (draw-pipeline plan, step 3c: the queue route is gone): a short batch the workers take (two frames
// of 1 M points) armed without their funded admission, so that its read can find no buffer to swap in and its records
// would go to the screen's queue or be left out; or armed with fewer frames than planned (a short batch keeps its
// count, `plan::admitted`, as the workers' ceiling never grants it less: `ledger::ceiling`).
#[test]
fn a_short_batch_the_workers_take_is_funded_and_keeps_its_count() {
    let one_m = crate::model::mdepths().iter().position(|d| d.1 == 1_000_000).unwrap();
    let mut r = Run::with_model(5, 1_000_000_000, |m| m.mdepth = one_m);
    plan::force_prearm(Some(false));
    r.workers.fund.store(true, Relaxed);
    r.workers.ledger.declare(Owner::Samples, 2);
    for _ in 0..3 {
        r.u.borrow_mut().trace.clear();
        r.l.pass();
        assert_eq!(arms(&r.u).0, vec![2], "armed as planned");
    }
    let caps = r.workers.caps.lock().unwrap().clone();
    assert_eq!(caps, vec![2; 3], "each fresh arm admitted");
    assert_eq!((plan::admitted(2, 1), plan::admitted(4, 0)), (2, 4), "a short batch keeps its count");
    let records = r.workers.records.lock().unwrap().clone();
    assert!(records.len() == 3 && records.iter().all(|r| r.members() == Some((0..2, 2))), "funded, sealed");
    let ledger = &r.workers.ledger;
    assert_eq!((ledger.reserved(), ledger.charged(Owner::Samples)), (0, 0), "every admission back");
}

// Break it catches (ADR 0088 decision 1; #998, the locked cadence), through the workers' record of each batch
// (`Record` on a frozen step clock: its source due a fixed time after the admission) and the simulated unit's own
// clock: a fill planned before the wait for the first record (a late first record then moved the read past the
// deadline), a fill that ended when the ring was full instead of at the batch's slot, a fill capped at the rule's 25 ms
// although the slot is later, a read not planned before the deadline, or a batch without a target that waited other
// than the rule. Ten granted, arming ahead off, the first batch after the settings left out by the board's own rule.
#[test]
fn the_fill_ends_at_the_batch_s_slot_on_the_unit_s_clock() {
    // (records read, sim time from the pass's start to the read-out, planned read and the way besides the drawing
    // before the source's deadline, `ledger::way_ns`); the call that takes the deadline comes some 0.5 ms of simulated
    // register access after the pass's start
    let read = |grant: u32, trigger_ms: i128, due_ms: Option<u64>| {
        let mut r = Run::with_period(grant, trigger_ms * 1_000_000_000_000);
        plan::force_prearm(Some(false));
        r.workers.fund.store(true, Relaxed);
        r.workers.ledger.declare(Owner::Samples, 2);
        r.l.pass();
        // (the stub's 0 is no target.) The workers' deadline is that of a source planned the held step longer
        // (`plan::held_source`): the batch's slot is `due_ms` after the call, a held step before the deadline
        r.workers.source_left.store(due_ms.map_or(0, |d| d * 1_000_000 + plan::held_ns()), Relaxed);
        let stamp = r.l.armed.as_ref().map_or(0, |a| a.1);
        let way = crate::drawpipe::ledger::way_ns(crate::pacing::period_ns()) / 1000;
        let planned = r.l.armed.read.planned_us(stamp, 1) + way;
        r.u.borrow_mut().trace.clear();
        let t0 = r.u.borrow().now_us();
        r.l.pass();
        let u = r.u.borrow();
        let played = u.trace.iter().find_map(|e| match e {
            Event::Played { us, .. } => Some(*us),
            _ => None,
        });
        let count = r.l.batch.fresh.as_ref().map(|f| f.2).expect("read");
        (count, played.expect("read out") - t0, planned as i128)
    };
    // no target: the rule, 25 ms after the first record (a trigger every 5 ms: the first and five more)
    assert_eq!(read(10, 5, None).0, 6, "the rule");
    // due 40 ms after the call: the read-out starts the planned read before it, beyond the rule's 25 ms. The first
    // record comes 4.3 ms after the call: a fill counted from it to the deadline read 4.3 ms late
    let (n, at, planned) = read(10, 5, Some(40));
    let way = crate::drawpipe::ledger::way_ns(crate::pacing::period_ns()) as i128 / 1000;
    assert_eq!(planned, plan::ReadCost::COLD_US as i128 + way, "nothing measured yet");
    assert!((40_000 - planned..40_000 - planned + 1_000).contains(&at), "read out at {} us", at);
    assert!((6..=7).contains(&n), "the records of 33.8 ms at one every 5 ms: {}", n);
    // a full ring holds to the slot: five granted, a trigger every millisecond, due 20 ms after the call
    let (n, at, planned) = read(5, 1, Some(20));
    assert!((20_000 - planned..20_000 - planned + 1_000).contains(&at), "held to the slot, read out at {} us", at);
    assert_eq!(n, 5, "the ring's five");
    // already due: the shortest fill after the first record
    let (n, at, _) = read(10, 1, Some(0));
    let min = plan::FILL_MIN_US as i128;
    assert!((min..min + 1_300).contains(&at), "read out at {} us", at);
    assert!((4..=6).contains(&n), "four milliseconds of records: {}", n);
}

// Break it catches (#998, the fork's time-bounded fill; the DHO924S on `2cd768705`: 1 ch 1 us/div 18 to 24 % below
// main with a count fixed for the settings): a locked batch whose fill waits past its slot for a count once its
// settings are measured, instead of reading at its slot what the ring holds then. Ten granted, a trigger every 5 ms,
// the slot 40 ms after the call: the ring holds some seven at the slot, measured or not.
#[test]
fn a_locked_batch_reads_at_its_slot_what_the_ring_holds() {
    let read = |measure: bool| {
        let mut r = Run::with_period(10, 5_000_000_000_000);
        plan::force_prearm(Some(false));
        r.workers.fund.store(true, Relaxed);
        r.workers.ledger.declare(Owner::Samples, 2);
        r.l.pass();
        r.workers.source_left.store(40_000_000 + plan::held_ns(), Relaxed);
        let stamp = r.l.armed.read.last_stamp();
        if measure {
            measured(&mut r.l.armed.read, stamp, 8);
            let (k, most) = r.l.armed.read.split(stamp, crate::pacing::period_ns() / 1000);
            let (off, trial) = (r.l.armed.read.off, r.l.armed.read.trial);
            assert_eq!((k, off, matches!(trial, plan::Trial::Locked(_))), (1, None, true), "locked, its trial on");
            assert!(most > 10, "the step's ceiling above the grant: {}", most);
        }
        r.l.pass();
        r.l.batch.fresh.as_ref().map(|f| f.2).expect("read")
    };
    for measure in [false, true] {
        let n = read(measure);
        assert!((6..=8).contains(&n), "the records at the slot, measured {}: {}", measure, n);
    }
}

// Break it catches (#998): the first record's wait taken out of the fill twice or not at all, a fill below the least
// or above the most, a slot planned for a record as long as the rule's wait, a held fill without a target, or a read
// a record not handed to the fill (a ring that holds more would read past the slot).
#[test]
fn the_planned_fill_is_what_is_left_to_the_slot() {
    use oos_hal::dho::seq::Fill;
    let p = |tdiv_s: f64| oos_hal::dho::hz::prep(3, (tdiv_s * 1e15) as i128, 100_000, 0);
    let fast = p(1e-6);
    const STEP_US: u64 = 31_000;
    let rule = plan::FILL_MS * 1000;
    let held = |wait_us, frame_ns| Fill { wait_us, hold: true, frame_ns, least_us: plan::FILL_MIN_US, full_us: 0 };
    let cold = (2_000, 0);
    let no_target = Fill { wait_us: rule, hold: false, frame_ns: 0, least_us: 0, full_us: 0 };
    assert_eq!(plan::planned_fill(&fast, None, 7, cold, (STEP_US, 1)), no_target, "no target: the rule");
    // due at 31 ms, the first record at 3 ms, a read of 2 ms: 26 ms, held
    assert_eq!(plan::planned_fill(&fast, Some(31_000), 3_000, cold, (STEP_US, 1)), held(26_000, 0));
    // the same slot with the first record 9 ms late: the fill is shorter by that, the read stays at the slot
    assert_eq!(plan::planned_fill(&fast, Some(31_000), 12_000, cold, (STEP_US, 1)), held(17_000, 0));
    let least = held(plan::FILL_MIN_US, 0);
    assert_eq!(plan::planned_fill(&fast, Some(31_000), 40_000, cold, (STEP_US, 1)), least, "past due: the least");
    let most = held(plan::SLOT_MAX_US, 0);
    assert_eq!(plan::planned_fill(&fast, Some(1_000_000), 0, cold, (STEP_US, 1)), most, "far due: the most");
    // a step longer than the most (a 20 Hz panel: 150 ms) is the most: a batch aimed a step ahead takes its step, so
    // one aim a batch does not run ahead of the steps
    assert_eq!(plan::planned_fill(&fast, Some(1_000_000), 0, cold, (150_000, 1)), held(150_000, 0), "a long step");
    // a read of 0.3 ms a record: the slot 28 ms after the first record, less 0.3 ms for each record in the ring, so
    // that with 40 the fill ends at 16 ms and their read at the slot; not below the least
    let f = plan::planned_fill(&fast, Some(31_000), 3_000, (0, 300_000), (STEP_US, 1));
    assert_eq!(f, held(28_000, 300_000));
    assert_eq!((f.end_us(1), f.end_us(40), f.end_us(100)), (27_700, 16_000, plan::FILL_MIN_US));
    // a record as long as the rule's wait has no slot and no fill
    let none = Fill { wait_us: 0, hold: false, frame_ns: 0, least_us: 0, full_us: 0 };
    assert_eq!(plan::planned_fill(&p(5e-3), Some(31_000), 0, (0, 0), (STEP_US, 1)), none);
}

// Break it catches (#998): a read cost that keeps another settings' reads, plans the mean alone (half the reads late),
// does not follow a dearer read, or plans a batch's read whatever its records (a read as long as its records: the
// FPGA plays every sample of a compressed one).
#[test]
fn the_read_cost_follows_the_reads_of_its_settings() {
    let mut c = plan::ReadCost::default();
    assert_eq!((c.plan(1), c.planned_us(1, 50)), ((plan::ReadCost::COLD_US, 0), plan::ReadCost::COLD_US), "cold");
    c.took(1, 6_000, 20, 0);
    assert_eq!((c.plan(1), c.planned_us(1, 20), c.planned_us(1, 40)), ((0, 300_000), 6_000, 12_000), "a record's");
    c.took(1, 10_000, 20, 0);
    assert_eq!(c.planned_us(1, 20), 7_000 + 2 * 1_000, "the mean and twice the deviation");
    assert_eq!(c.plan(2), (plan::ReadCost::COLD_US, 0), "other settings: cold");
    c.took(2, 1_000, 4, 0);
    assert_eq!(c.planned_us(2, 4), 1_000, "measured anew");
    assert_eq!(c.planned_us(2, 1), 250, "the least batch, one record");
}

// Break it catches (#998, the thread's drawing in its fills): the thread's time for the workers told an admission cold
// or of other settings, beyond the step (the first fill of a view runs long), without the read of the batch, or
// without twice the least fill to spare; or the thread drawing a frame that does not fit the time left of its fill
// (the read then misses its slot), or drawing without a cost.
#[test]
fn the_thread_draws_in_its_fill_where_a_frame_fits_and_tells_its_time() {
    let mut c = plan::ReadCost::default();
    assert_eq!(c.ask(1, 30_000), (plan::ReadCost::COLD_US, 0, u32::MAX, 1), "cold");
    // a fill of 10 ms and a read of 15 ms: 25 ms, less twice the least fill
    c.took(1, 15_000, 30, 10_000);
    assert_eq!(c.ask(1, 30_000), (500, 25_000 - 2 * plan::FILL_MIN_US, u32::MAX, 1), "no way measured yet");
    assert_eq!(c.ask(2, 30_000).1, 0, "other settings");
    let mut long = plan::ReadCost::default();
    long.took(1, 15_000, 30, 40_000);
    assert_eq!(long.ask(1, 30_000).1, 30_000 - 2 * plan::FILL_MIN_US, "at most the step");
    // a frame of 0.7 ms: drawn with 0.9 ms left, not with less
    assert!(plan::helps(900, Some(700_000)) && !plan::helps(899, Some(700_000)));
    assert!(!plan::helps(1_000_000, None), "no cost measured: no drawing");
}

// Break it catches (#998, the fork's time-bounded fill; Dots Auto on the DHO924S: some 70 records a step read for
// 38 ms, each read later than the one before until a step lost its picture, 13 % of the steps late): a batch armed with
// every frame its plan allows whatever its read takes, a ceiling that leaves out the way to the ring or the ring's
// fill, plans the read with twice its deviation (the fill already does), keeps the least fill (the fill's time sets
// the count), takes three quarters of the step or ignores the last read's lateness, or binds before anything is
// measured.
#[test]
fn a_batch_arms_no_more_records_than_its_way_ring_and_read_fit_in_the_step() {
    let mut c = plan::ReadCost::default();
    assert_eq!(c.frames(1, 30_800), u32::MAX, "cold: unbounded");
    // a read of 0.44 ms a record, 3 ms from the read before to the fill's start, the ring not measured: the read
    // alone after the way to the fill, (30.8 - 3) / 0.44 = 63
    c.took(1, 30_800, 70, 4_000);
    assert_eq!(c.frames(1, 30_800), u32::MAX, "the way to the fill not measured yet");
    c.prep(Some(3_000), 0);
    assert_eq!(c.frames(1, 30_800), 63);
    // the ring measured: 0.5 ms from the read to its start, 20 us a record, (30.8 - 0.5) / 0.46 = 65
    c.ring(Some(500), 20_000);
    assert_eq!(c.frames(1, 30_800), 65);
    // a dearer read at the mean, not its deviation: 0.455 ms, (30.3) / 0.475 = 63
    c.took(1, 35_000, 70, 4_000);
    assert_eq!(c.frames(1, 30_800), 63);
    // a read 10 ms past its slot: the next batch makes it up, 20.3 / 0.475 = 42
    c.prep(Some(4_000), 10_000);
    assert_eq!(c.frames(1, 30_800), 42);
    assert_eq!(c.frames(2, 30_800), u32::MAX, "other settings");
}

// Break it catches (`acq.flow`, ADR 0121): batches read back to back that may take the whole step (a step without one
// now and then: late), the share taken where the switch is off, the lock is off, the workers' grant bounds a batch
// (their drawing already takes the step) or its plan does (several batches a step, each with its way); or an admission
// told the read of one record (aimed at the step its first record makes, its own read then ends past that step's
// deadline) instead of the fill and read of the records it may arm and the margin; or told a batch's time before the
// ring is measured.
#[test]
fn a_batch_read_back_to_back_fits_fifteen_sixteenths_of_a_step_and_is_aimed_by_its_own_read() {
    let _flow = Flow;
    let mut c = plan::ReadCost::default();
    c.took(1, 30_800, 70, 4_000);
    c.prep(Some(3_000), 0);
    plan::force_flow(Some(true));
    c.planned(300);
    assert_eq!(c.ask(1, 30_800).0, 440, "nothing granted yet: one record's read");
    c.grant(70, (70, 1));
    assert_eq!(c.ask(1, 30_800).0, 440, "the ring not measured: one record's read");
    // the ring measured: 0.5 ms from the read to its start, 20 us a record; 30.8 * 15 / 16 = 28.875 ms of the step,
    // (28.875 - 0.5) / 0.46 = 61, told 61 * 0.46 = 28.06 ms and a quarter step, 7.7 ms
    c.ring(Some(500), 20_000);
    assert_eq!(c.ask(1, 30_800), (35_760, 30_800 - 2 * plan::FILL_MIN_US, 61, 1));
    assert!(c.flow);
    assert_eq!(c.frames(1, 30_800), 61);
    // other settings, as a RUN after a STOP is (a new stamp, #1086): no batch shares a step until a held read measured
    // them, so the first ones are aimed past the last step of the run before (`Ledger::step_for`)
    let mut after = std::mem::take(&mut c);
    assert_eq!(after.ask(2, 30_800).0, plan::ReadCost::COLD_US, "cold under the new stamp");
    assert!(!after.flow, "nothing shared under a new stamp");
    c = after;
    plan::force_flow(Some(false));
    assert_eq!(c.ask(1, 30_800), (440, 30_800 - 2 * plan::FILL_MIN_US, 65, 1), "off: the whole step, one record");
    assert!(!c.flow);
    // the workers bound a batch below the read's room: one batch a step held to its slot, as without the switch
    plan::force_flow(Some(true));
    let mut bound = plan::ReadCost::default();
    bound.planned(300);
    bound.took(1, 30_800, 70, 4_000);
    bound.prep(Some(3_000), 0);
    bound.ring(Some(500), 20_000);
    bound.grant(40, (61, 1));
    assert_eq!(bound.ask(1, 30_800), (440, 30_800 - 2 * plan::FILL_MIN_US, 65, 1), "the grant binds");
    // a grant above the room (a cold batch that asked for more): back to back
    c.grant(62, (100, 1));
    assert!(c.ask(1, 30_800).2 == 61 && c.flow, "the grant above the room");
    // a plan that allows fewer records than the room (the frame ring, a short record): held to the slot
    c.planned(60);
    assert!(c.ask(1, 30_800).2 == 65 && !c.flow, "the plan binds");
    c.planned(61);
    // the lock off: no share, one record's read
    let mut free = plan::ReadCost::default();
    free.planned(300);
    free.took(1, 30_800, 70, 4_000);
    free.prep(Some(3_000), 0);
    free.grant(70, (70, 1));
    free.ring(Some(500), 20_000);
    free.off = Some(true);
    assert_eq!(free.ask(1, 30_800), (440, 30_800 - 2 * plan::FILL_MIN_US, u32::MAX, 0));
    assert!(!free.flow);
}

// Break it catches (`acq.flow`, ADR 0121 item 2; review of #1142): the slot the board runs holding a fill to its slot
// with the switch (the ring full early, the read held anyway), or not holding it without; the fill read back to back
// measured to the slot instead of to the last look before the ring was full, so the read is taken as longer.
#[test]
fn a_slot_read_back_to_back_does_not_hold_its_fill() {
    let p = oos_hal::dho::hz::prep(3, 1_000_000_000, 100_000, 0);
    let held = plan::Slot::of(31_000, (0, 500_000), 31_000, 0, false);
    assert!(held.fill(&p, 1_000).hold, "the lock: held to the slot");
    let slot = plan::Slot::of(31_000, (0, 500_000), 31_000, 0, true);
    let f = slot.fill(&p, 1_000);
    assert!(!f.hold && f.wait_us > 0, "back to back: planned, not held: {:?}", f);
    // looks at the ring every 200 us from the first record (the HAL's loop), each with fewer than the 20 armed; full
    // before the fourth, which ends the fill without a look
    let mut helper = Default::default();
    let mut idle = plan::help_in_fill(None, &mut helper, (&slot, 20));
    for (k, count) in [5, 10, 15].into_iter().enumerate() {
        idle(f.end_us(count).saturating_sub(200 * k as u64), count);
    }
    drop(idle);
    let mut c = plan::ReadCost::default();
    slot.read_done(&mut c, 1, 1_000 + 10_800, 20);
    // the fill to a look after the last one (400 + 200 us after the first record), the read 10.2 ms for 20 records;
    // held to the slot it would be measured from its end, not from the ring's
    assert_eq!(c.plan(1), (0, 510_000));
}

/// `acq.flow` back to the switch's own value when the test ends.
struct Flow;

impl Drop for Flow {
    fn drop(&mut self) {
        plan::force_flow(None);
    }
}

/// `ReadCost` after `n` clean held reads of a view like Dots On at the reference view as the cadence model has it
/// (stamp `stamp`): 26 records read in 15.6 ms (0.6 ms each), 1 ms from the read before to the fill, the ring from 0.6
/// ms after it at 0.2 ms a record, every record asked granted.
fn measured(c: &mut plan::ReadCost, stamp: u64, n: u32) {
    for _ in 0..n {
        c.took(stamp, 15_600, 26, 5_000);
        c.prep(Some(1_000), 0);
        c.ring(Some(600), 200_000);
        c.grant(26, (26, 1));
    }
}

// Break it catches (#998, the fork's time-bounded fill; the DHO924S on `2cd768705`: 1 ch 1 us/div 149 records a step
// in Dots and 159 in Auto, frozen for the settings, against main's 182 and 208): a count fixed for the settings or
// only lowered, K batches a step, or a ceiling taken before the measures. One batch a step, its ceiling following the
// measures up and down, and the workers' view not freezing it.
#[test]
fn one_batch_a_step_whose_ceiling_follows_the_measures() {
    let mut c = plan::ReadCost::default();
    assert_eq!(c.split(1, 30_800), (1, u32::MAX), "nothing measured: one batch, unbounded");
    measured(&mut c, 1, 8);
    // (30.8 - 0.6) / (0.6 + 0.2) = 37
    assert_eq!((c.split(1, 30_800), c.per_step, c.off), ((1, 37), 1, None), "locked, its trial on");
    // a cheaper read raises it: 0.4 ms a record, (30.2) / (0.55 + 0.2) = 40 after one read
    c.took(1, 10_400, 26, 5_000);
    assert_eq!(c.split(1, 30_800), (1, 40), "up with a cheaper read");
    for _ in 0..16 {
        c.took(1, 10_400, 26, 5_000);
    }
    assert_eq!(c.split(1, 30_800), (1, 50), "settled: 30.2 / 0.6");
    // a dearer one lowers it again
    for _ in 0..16 {
        c.took(1, 26_000, 26, 5_000);
    }
    assert_eq!(c.split(1, 30_800), (1, 25), "down with a dearer read: 30.2 / 1.2");
    c.view(Some(2));
    assert_eq!(c.split(1, 30_800), (1, 25), "a new view of the workers: the same");
    for _ in 0..50 {
        assert_eq!(c.split(1, 30_800).0, 1, "never more than one batch a step");
    }
}

// Break it catches (#998, the lock per view; the DHO924S on `f6d54bbd3`: 1 ch 1 ms/div at 100 k locked, 9 % fewer
// records a second, as its fill to the slot is longer than a step and its ring never measured): the choice for a view
// of a few records a batch waiting for a measure of the ring it never gets, or taken at one and a half records (the
// gate view, some three a step: 7.8 % of its steps late locked against main's 0.2 %).
#[test]
fn a_view_of_under_four_records_a_batch_is_unlocked_without_its_ring_measured() {
    for (records, off) in [(1, true), (3, true), (4, false)] {
        let mut c = plan::ReadCost::default();
        for _ in 0..8 {
            c.took(1, 2_400, records, 25_000);
            c.prep(Some(17_000), 0);
        }
        let k = c.split(1, 30_800).0;
        assert_eq!(k == 0, off, "{} records a batch: {:?}", records, (k, c.off));
        // a new view of the workers under the same settings keeps the decision (`ReadCost::view`)
        c.view(Some(7));
        assert_eq!(c.split(1, 30_800).0 == 0, off, "{} records a batch, a new view", records);
    }
}

// Break it catches (#998, the DHO924S on `4871476fb`: 1 ch 1 us/div after 1 ch 5 ns/div in one run of oos-ui read
// main's one or two batches a step): the lock left off for one view kept off for every view after it, as no batch of
// theirs was aimed and no held read measured them; or a view left off that decides anew at every admission.
#[test]
fn a_view_left_unlocked_leaves_the_next_settings_to_decide_anew() {
    let mut c = plan::ReadCost::default();
    for _ in 0..8 {
        c.took(1, 2_400, 1, 25_000);
        c.prep(Some(17_000), 0);
    }
    assert_eq!(c.split(1, 30_800), (0, u32::MAX), "one record a batch: off");
    for _ in 0..100 {
        assert_eq!(c.split(1, 30_800), (0, u32::MAX), "off for its settings, every admission");
    }
    // new settings: one batch a step, cold, aimed (its admission gets a source, its fill is held and measured)
    let (_, _, most, per_step) = c.ask(2, 30_800);
    assert_eq!((per_step, most), (1, u32::MAX), "new settings: cold, not off");
    measured(&mut c, 2, 8);
    assert_eq!(c.split(2, 30_800), (1, 37), "and bounded once measured");
    assert_eq!((c.off, matches!(c.trial, plan::Trial::Locked(_))), (None, true), "its trial on");
}

// Break it catches (#998, the locked cadence's records a step): a locked batch bounded by the 4 MB of one read where
// the frame ring holds more (1 ch 1 us/div: 140 a step locked, 4,541 a second on the DHO924S against main's 6,763), one
// past the read-out buffers' bytes, or a lift of a plan another bound sets (SINGLE, the frame ring itself).
#[test]
fn a_locked_batch_is_bound_by_the_frame_ring_not_by_one_read() {
    let s = oos_hal::dho::seq::Settings { tdiv: 1e-6, ..Default::default() };
    let p = oos_hal::dho::hz::prep(1, oos_hal::dho::seq::tdiv_fs(s.tdiv), 0, 0);
    let b = plan::batch_plan(&s, &p);
    let fb = oos_hal::dho::seq::frame_bytes(&b, &p);
    assert!(b.frames as usize * fb <= 4_000_000 && b.frames < p.max_frames, "the plan: one read, {}", b.frames);
    let bytes = (3 * oos_hal::dho::bus::MAX_READ / fb) as u32;
    assert_eq!(plan::lifted(&b, &p), p.max_frames.min(1000).min(bytes), "the lift: the frame ring, the buffers");
    assert!(plan::lifted(&b, &p) > b.frames, "more than one read");
    let single = plan::batch_plan(&oos_hal::dho::seq::Settings { single: true, ..s.clone() }, &p);
    assert_eq!(plan::lifted(&single, &p), 1, "SINGLE: one");
    let fewer = oos_hal::dho::seq::Settings { frames: b.frames - 1, ..b.clone() };
    assert_eq!(plan::lifted(&fewer, &p), b.frames - 1, "another bound: as planned");
}

/// `ReadCost` after `n` batches of a view like Dots On at the reference view, one a step from `t_us` on (stamp
/// `stamp`): 26 records read in 22 ms after a fill of 5 ms, 1.5 ms from the read before to the fill, 0.6 ms to the
/// ring's start, 0.2 ms a record in it; the time after the last read.
fn steady(c: &mut plan::ReadCost, stamp: u64, mut t_us: u64, n: u32) -> u64 {
    for _ in 0..n {
        let first = t_us + 1_500;
        c.took(stamp, 22_000, 26, 5_000);
        c.prep(c.since_read(stamp, first, 30_800), 0);
        c.ring(c.since_read(stamp, t_us + 600, 30_800), 200_000);
        t_us = first + 5_000 + 22_000;
        c.read_end(stamp, t_us);
    }
    t_us
}

// Break it catches (#998, review of #1022): a sample of the way taken across a STOP, a pause of the trigger or a
// change of settings (the time since the last read, whatever came between): after a 10 s STOP `frames` was 1 for 17
// batches, after a 300 ms reconfiguration for 9, the batches at their legal minimum, and the lock's choice for the
// settings taken inside that window.
#[test]
fn a_gap_between_two_reads_is_no_sample_of_the_way() {
    let mut c = plan::ReadCost::default();
    let t = steady(&mut c, 1, 1_000_000, 40);
    let settled = c.frames(1, 30_800);
    assert!((24..=30).contains(&settled), "settled: {}", settled);
    // RUN after a 10 s STOP, the same settings: the first batches as before
    let t = steady(&mut c, 1, t + 10_000_000, 1);
    assert_eq!(c.frames(1, 30_800), settled, "after the STOP");
    assert_eq!(c.since_read(1, t + 10_000_000, 30_800), None, "a gap is no sample");
    assert_eq!(c.since_read(2, t + 5_000, 30_800), None, "new settings within a step: no sample either");
    // new settings after a 300 ms reconfiguration: cold for their first read, then as measured, never 1
    c.took(2, 22_000, 26, 5_000);
    c.prep(c.since_read(2, t + 300_000, 30_800), 0);
    c.read_end(2, t + 330_000);
    assert_eq!(c.frames(2, 30_800), u32::MAX, "the first read of new settings: no way measured yet");
    steady(&mut c, 2, t + 330_000, 1);
    assert_eq!(c.frames(2, 30_800), settled, "the second: as measured");
}

// Break it catches (#998, the lock per view, review of #1022): the choice for the settings taken from reads whose way
// spans a gap, or before eight clean reads: workers bound with a short read (1 ch 5 ns/div) right after a change of
// settings must still turn the lock off, and a view that the read bounds must keep it.
#[test]
fn the_lock_s_choice_counts_only_clean_reads() {
    let mut c = plan::ReadCost::default();
    // the workers grant 400 of 1,000 records a step, read at 2 us each, after a 300 ms change of settings
    let mut t = 5_000_000;
    for i in 0..12 {
        let first = t + 1_000;
        c.took(3, 300 + 800, 400, 5_000);
        c.prep(c.since_read(3, first, 30_800), 0);
        c.ring(c.since_read(3, t + 100, 30_800), 10_000);
        c.grant(400, (1_000, 1));
        let (k, _) = c.split(3, 30_800);
        assert_eq!(k == 0, i >= 8, "read {}: the lock off from the eighth clean read on", i);
        t = first + 5_000 + 1_100;
        c.read_end(3, t);
    }
    // Dots On, bound by the 4 MB read: kept
    let mut on = plan::ReadCost::default();
    steady(&mut on, 1, 1_000_000, 20);
    on.grant(26, (26, 1));
    assert_ne!(on.split(1, 30_800).0, 0, "the reference view stays locked");
}

// Break it catches (#998, review of #1022): records of 25 ms or more aimed at a step, whose fill is never held and
// whose read is never measured for a slot (the cold 2 ms read for good), or a view aimed with the lock off (K 0).
#[test]
fn records_of_the_rule_s_wait_or_more_are_not_aimed() {
    let p = |tdiv: f64| oos_hal::dho::hz::prep(1, oos_hal::dho::seq::tdiv_fs(tdiv), 100_000, 0);
    assert!(plan::aims(1, &p(5e-6)) && plan::aims(2, &p(1e-3)), "short records: aimed");
    assert!(!plan::aims(0, &p(5e-6)), "the lock off: not aimed");
    assert!(!plan::aims(1, &p(5e-3)), "records of 50 ms: not aimed");
}

// Break it catches (#998, the fork's time-bounded fill; the DHO924S on `f6d54bbd3`: 1 ch 1 us/div 4,541 records a
// second, one batch of the 4 MB plan a step): an aimed batch armed with the 4 MB of one read, so that a step's fill
// can hold no more than some 140 records where its time fits some 210. Aimed, it arms what a locked batch may
// (`plan::lifted`); its admission asks the workers for as many.
#[test]
fn an_aimed_batch_arms_past_the_4_mb_plan() {
    let us1 = tscales().iter().position(|&t| t == 1e-6).unwrap();
    let mut r = Run::with_model(1_000, 1_000_000_000_000, |m| m.tscale = us1);
    plan::force_prearm(Some(false));
    r.workers.fund.store(true, Relaxed);
    r.workers.ledger.declare(Owner::Samples, 2);
    r.workers.source_left.store(40_000_000 + plan::held_ns(), Relaxed);
    r.l.pass();
    let planned = r.l.batch.fresh.as_ref().map(|f| f.2).unwrap_or(0);
    r.u.borrow_mut().trace.clear();
    r.l.pass();
    let caps = r.workers.caps.lock().unwrap().clone();
    let asked = *caps.last().expect("admitted");
    assert!(asked > 150, "asked past the 4 MB plan of some 140: {} ({:?}, read {})", asked, caps, planned);
}

/// The lock's trial under the settings 1 after `measured`: reads of 26 records a step (30.8 ms) while it is locked,
/// then of `free` records every 20 ms while it runs free, with a STOP of 2 s after the `pause`-th locked read and,
/// free, a late picture of the screen's every `late_every`-th step (0: none); the admissions in between as the board
/// asks them (`ReadCost::split`). The choice, and how many reads each window took.
fn trial(free: u32, pause: u32, late_every: u64) -> (Option<bool>, u32, u32) {
    let mut c = plan::ReadCost::default();
    measured(&mut c, 1, 8);
    let (mut t, mut locked, mut unlocked, mut free_from) = (1_000_000, 0, 0, None);
    // the screen's steps of 30.8 ms so far, and the late ones among them: every `late_every`-th since the lock went off
    let mut steps_late = |t: u64, free: bool| {
        let steps = t / 30_800;
        let from = *free_from.get_or_insert(steps);
        let late = match (free, late_every) {
            (true, 1..) => steps / late_every - from / late_every,
            _ => 0,
        };
        if !free {
            free_from = None;
        }
        (late, steps)
    };
    while c.off.is_none() {
        let (k, _) = c.split(1, 30_800);
        assert!(k <= 1 && locked + unlocked < 200, "one batch a step or none, a trial that ends");
        if k == 1 {
            locked += 1;
            t += 30_800 + if locked == pause + 1 { 2_000_000 } else { 0 };
            c.trial_read(1, t, (26, steps_late(t, false)));
        } else {
            unlocked += 1;
            t += 20_000;
            c.trial_read(1, t, (free, steps_late(t, true)));
        }
    }
    for _ in 0..100 {
        assert_eq!(c.split(1, 30_800).0 == 0, c.off == Some(true), "decided once for the settings");
    }
    (c.off, locked, unlocked)
}

/// `trial` with a free run of 26 records every 20 ms on a screen of eight steps a read: `late` late pictures in its
/// window of 200 steps, and `after` more that the screen counts only after it, while the free run goes on to its end
/// (`TRIAL_DRAIN_US`: 40 steps more).
fn free_late(late: u64, after: u64) -> Option<bool> {
    let mut c = plan::ReadCost::default();
    measured(&mut c, 1, 8);
    let (mut t, mut free) = (1_000_000, 0);
    while c.off.is_none() {
        if c.split(1, 30_800).0 == 1 {
            // each trial's free window as the first's (a kept lock is tried again, `plan::TRIAL_AGAIN_US`)
            (t, free) = (t + 30_800, 0);
            c.trial_read(1, t, (26, (0, t / 30_800)));
        } else {
            // from the end of the window's second read on, its late pictures spread over its 25 reads, then those
            // the screen counts later
            free += 1;
            t += 20_000;
            let counted = late * (free.clamp(2, 27) as u64 - 2) / 25 + if free > 28 { after } else { 0 };
            c.trial_read(1, t, (26, (counted, 8 * free as u64)));
        }
        assert!(t < 10_000_000, "a trial that ends");
    }
    c.off
}

// Break it catches (the lock per view by its rate; 2026-12-10, against main before the lock: 1 ch 200 ns/div -42 % on a
// DHO804, 1 ch 1 us/div Dots On -17 % and 4 ch 1 us/div Auto -17 % on the DHO924S): one batch a step held to its slot
// kept where the free run reads more records a second, or a trial that counts the reads admitted before its switch,
// reads of other settings, a STOP within a window, or a window shorter than `plan::TRIAL_US`. Locked 26 records a step,
// 844 a second: kept against a free run of 850 a second (17 records every 20 ms; the lock reads 99.3 %), off against
// 900 (18: 93.8 %). And the free run taken where its pictures are late (4 ch 10 us/div on the DHO924S, the first head
// of this rule: 752 records a second free against 670 locked, 33.9 % of its pictures late against none): 26 records a
// free read (1,300 a second) stays locked with a late picture every fourth step or every eighth (two in the window of
// some seventeen steps), goes free with one every 16th (one in the window: within 2 %, and one is always allowed, as
// the window cannot tell 2 % from none); over a window of 200 steps four go free and five keep the lock (the 2 %
// itself), and three the screen counts only after the window keep it too (the free run goes on until they are counted,
// `TRIAL_DRAIN_US`). And new settings in the free window run locked (the settings' stamp in `ReadCost::split`; without
// it the free run of the old settings carried over to the new ones, the lock never back).
#[test]
fn the_lock_s_trial_keeps_it_only_where_it_reads_as_many_records_as_the_free_run() {
    // each window: two reads not counted, then at least half a second and eight reads; 17 steps of 30.8 ms, 25 of 20 ms
    // and five more free until its late pictures are counted (`TRIAL_DRAIN_US`)
    assert_eq!(trial(17, 0, 0), (Some(false), 103, 64), "17 a free read: kept, after a second trial two seconds on");
    assert_eq!(trial(18, 0, 0).0, Some(true), "18 a free read: off");
    assert_eq!(trial(26, 0, 0).0, Some(true), "26: off");
    assert_eq!(trial(10, 0, 0).0, Some(false), "10: kept");
    // faster free, but late: kept above the gate's 2 %, off within it
    assert_eq!(trial(26, 0, 4).0, Some(false), "26 a free read, a quarter late: kept");
    assert_eq!(trial(26, 0, 8).0, Some(false), "26 a free read, two late in the window: kept");
    assert_eq!(trial(26, 0, 16).0, Some(true), "26 a free read, one late in the window: off");
    // a STOP in the locked window: the window starts again after it, not counted as a slow lock
    assert_eq!(trial(17, 5, 0), (Some(false), 108, 64), "a STOP after five reads");
    // the 2 % over a window of more steps (a free read every 20 ms, eight steps of a faster screen each: 200 steps in
    // the window): four late pictures go free, five keep the lock
    assert_eq!((free_late(4, 0), free_late(5, 0)), (Some(true), Some(false)), "2 % of 200 steps");
    assert_eq!(free_late(0, 6), Some(false), "late pictures of the window counted after it");
    // new settings while the free window runs: locked and cold, as any new settings (`off_for`, the trial of its own)
    let mut c = plan::ReadCost::default();
    measured(&mut c, 1, 8);
    let mut t = 1_000_000;
    while c.split(1, 30_800).0 == 1 {
        t += 30_800;
        c.trial_read(1, t, (26, (0, t / 30_800)));
    }
    assert!(matches!(c.trial, plan::Trial::Free(..)), "the free window: {:?}", c.trial);
    assert_eq!(c.split(2, 30_800), (1, u32::MAX), "new settings in the free window: locked, cold");
    assert_eq!(c.split(1, 30_800).0, 0, "the settings of the trial still free");
    // a read of other settings is no part of it
    let mut c = plan::ReadCost::default();
    measured(&mut c, 1, 8);
    c.split(1, 30_800);
    (1..4).for_each(|i| c.trial_read(1, i * 30_800, (26, (0, i))));
    let before = c.trial;
    c.trial_read(2, 4 * 30_800, (1_000, (0, 4)));
    assert!(matches!(before, plan::Trial::Locked(_)) && c.trial == before, "other settings: {:?}", c.trial);
    // what the trial counts of a batch: what the intake gave the screen after its checks (a batch of two whose frame 0
    // the edge check kept: both; left out: one; a long one less frames 0 and 1; what the screen did not take)
    let given =
        |not_taken, filtered, no_buffer, avail| super::batch::Left { not_taken, filtered, no_buffer }.given(avail);
    assert_eq!((given(0, 0, 0, 2), given(0, 1, 0, 2), given(0, 2, 0, 26), given(3, 2, 1, 26)), (2, 1, 24, 20));
}

/// One read of the lock's trials under the settings `stamp` at `rates` records a second (locked, free): a locked read
/// every 31.25 ms (32 a second), a free one every 20 ms, the `n`-th read's records spread so that every run of reads
/// holds its rate (to a record); where `late`, a third of the screen's steps late, else none (the screen's count).
fn trial_step(
    c: &mut plan::ReadCost,
    stamp: u64,
    (t, n): (&mut u64, &mut u64),
    (locked, free): (u64, u64),
    late: bool,
) {
    let k = c.split(stamp, 30_800).0;
    *n += 1;
    let share = |rate: u64, a_second: u64| (rate * *n / a_second - rate * (*n - 1) / a_second) as u32;
    let records = if k == 1 { share(locked, 32) } else { share(free, 50) };
    *t += if k == 1 { 31_250 } else { 20_000 };
    let steps = *t / 31_250;
    c.trial_read(stamp, *t, (records, (if late { steps / 3 } else { 0 }, steps)));
}

/// The lock's trials under the settings 1 after `measured`, a first one at `first` records a second (locked, free) and,
/// where it keeps the lock on its rate, a second at `second`; the free run's pictures late in the first trial and in
/// the second where `late`. The choice, whether a second trial was due (`plan::Trial::Again`), and the time from the
/// first choice to the second trial's locked window (0: none).
fn two_trials(first: (u64, u64), second: (u64, u64), late: (bool, bool)) -> (Option<bool>, bool, u64) {
    let mut c = plan::ReadCost::default();
    measured(&mut c, 1, 8);
    let (mut t, mut n, mut kept_at, mut waited) = (1_000_000, 0, None, 0);
    while c.off.is_none() {
        let (rates, late) = if kept_at.is_some() { (second, late.1) } else { (first, late.0) };
        trial_step(&mut c, 1, (&mut t, &mut n), rates, late);
        match (kept_at, c.trial) {
            (None, plan::Trial::Again(_)) => kept_at = Some(t),
            (Some(at), plan::Trial::Locked(_)) if waited == 0 => waited = t - at,
            _ => {}
        }
        assert!(n < 1_000, "trials that end");
    }
    (c.off, kept_at.is_some(), waited)
}

/// Four visits of a view: records a second locked, free, and whether that one trial kept the lock.
type Visits = [(u64, u64, bool); 4];

/// The trials of the DHO924S's oos-ui log of 2026-12-17 (the 4 ch 1 us/div views, 2 ch 1 us/div, 1 ch 1 us/div and 4 ch
/// 10 us/div; RAM builds A = main before #1213, B = main with it, blocks A1 B1 B2 A2, four visits a view each): records
/// a second locked, free, and whether that one trial kept the lock. Every 4 ch 10 us/div line also said `its pictures
/// late`: its free run was late, the lock kept by that.
#[rustfmt::skip]
const LOGGED: [(&str, Visits); 28] = [
    ("A1 4ch-1us-peak", [(4082, 4635, false), (4241, 4743, false), (4147, 4696, false), (4175, 4799, false)]),
    ("A1 4ch-1us", [(4041, 4435, false), (4131, 4644, false), (4044, 4379, false), (4144, 4618, false)]),
    ("A1 4ch-1us-measure", [(4038, 4412, false), (4112, 4546, false), (4184, 4608, false), (4101, 4560, false)]),
    ("A1 4ch-1us-again", [(4136, 4595, false), (4263, 4556, false), (3867, 4330, false), (4094, 4604, false)]),
    ("A1 2ch-1us", [(4801, 5309, false), (4784, 5334, false), (4832, 5372, false), (5002, 5434, false)]),
    ("A1 1ch-1us", [(8640, 8635, true), (8743, 8645, true), (8676, 8589, true), (8733, 8549, true)]),
    ("A1 4ch-10us", [(883, 867, true), (888, 888, true), (895, 885, true), (892, 864, true)]),
    ("B1 4ch-1us-peak", [(4860, 5216, false), (4673, 4752, true), (4825, 5310, false), (4708, 5283, false)]),
    ("B1 4ch-1us", [(4831, 5268, false), (4734, 5246, false), (4749, 5264, false), (4746, 4920, false)]),
    ("B1 4ch-1us-measure", [(4553, 4967, false), (4884, 5237, false), (4781, 4799, true), (4561, 5113, false)]),
    ("B1 4ch-1us-again", [(4674, 4579, true), (4755, 4641, true), (4724, 4666, true), (4660, 5024, false)]),
    ("B1 2ch-1us", [(5072, 5615, false), (5057, 5603, false), (5231, 5618, false), (5202, 5727, false)]),
    ("B1 1ch-1us", [(8728, 8608, true), (8625, 8630, true), (8639, 8562, true), (8637, 8586, true)]),
    ("B1 4ch-10us", [(875, 859, true), (874, 870, true), (880, 862, true), (875, 871, true)]),
    ("B2 4ch-1us-peak", [(4309, 4983, false), (4168, 4822, false), (4535, 5242, false), (4400, 5095, false)]),
    ("B2 4ch-1us", [(4379, 4888, false), (4420, 5027, false), (4240, 4957, false), (4441, 5048, false)]),
    ("B2 4ch-1us-measure", [(4763, 5111, false), (4642, 5066, false), (4666, 5224, false), (4620, 5154, false)]),
    ("B2 4ch-1us-again", [(4604, 5163, false), (4792, 5097, false), (4657, 4639, true), (4617, 4945, false)]),
    ("B2 2ch-1us", [(4872, 5773, false), (4959, 5659, false), (5304, 5558, false), (5113, 5788, false)]),
    ("B2 1ch-1us", [(8686, 8502, true), (8674, 8652, true), (8683, 8605, true), (8706, 8577, true)]),
    ("B2 4ch-10us", [(893, 887, true), (881, 888, true), (890, 882, true), (894, 876, true)]),
    ("A2 4ch-1us-peak", [(4081, 4455, false), (4136, 4480, false), (4135, 4478, false), (3938, 4665, false)]),
    ("A2 4ch-1us", [(4012, 4568, false), (4007, 4377, false), (3926, 4388, false), (4005, 4603, false)]),
    ("A2 4ch-1us-measure", [(4036, 4367, false), (4033, 4633, false), (4217, 4648, false), (4091, 4608, false)]),
    ("A2 4ch-1us-again", [(3939, 4748, false), (4092, 4388, false), (4010, 4393, false), (4144, 4307, false)]),
    ("A2 2ch-1us", [(4781, 5545, false), (4860, 5583, false), (4849, 5460, false), (4801, 5368, false)]),
    ("A2 1ch-1us", [(8671, 8541, true), (8701, 8550, true), (8715, 8634, true), (8629, 8602, true)]),
    ("A2 4ch-10us", [(887, 876, true), (890, 869, true), (893, 883, true), (880, 864, true)]),
];

/// The two B visits of 4ch-1us-again whose first trial kept the lock and whose next logged trial (the stand-in for a
/// second trial) keeps it too: 4,755 against 4,641 (1.025) and 4,724 against 4,666 (1.012).
const STILL_KEPT: [(&str, usize); 2] = [("B1 4ch-1us-again", 0), ("B1 4ch-1us-again", 1)];

// Break it catches (#1216: after #1213 one trial kept the lock in 6 of 40 visits of the 4 ch 1 us/div views and 2 ch 1
// us/div on the DHO924S, at 0.98 to 1.03 locked against free, those visits then reading 10 to 24 % fewer records a
// second than the free ones): a lock kept on one pair of windows. 1 ch 1 us/div, which keeps it on its rate, reads 1.00
// to 1.02 in its 16 trials, so no threshold on the one pair tells the two apart (1.03 turns all 16 off, 0.99 keeps 5 of
// the 6); 4 ch 10 us/div keeps it because its free run is late (all 16 trials). Each of the 112 logged trials decides
// as it did on the unit; a lock kept on the rate runs a second trial two seconds later, here the next logged trial of
// the same view and block, and stays only where that keeps it too: 1 ch 1 us/div stays locked, 4 of the 6 go off, 2
// stay (`STILL_KEPT`): fewer, not none. A lock kept by late pictures runs no second trial. Also broken by a second
// trial that can only keep the lock, one at once or sooner than two seconds, one after a keep by late pictures, one
// blind to late pictures, or a threshold of 1 (a 1 ch 1 us/div trial read 0.9994) or 1.03.
#[test]
fn a_lock_kept_by_one_trial_on_its_rate_stays_only_where_a_second_keeps_it_too() {
    let (mut again, mut off_later) = (0, 0);
    for (view, pairs) in LOGGED {
        let (suits, late) = (view.ends_with(" 1ch-1us") || view.ends_with(" 4ch-10us"), view.ends_with(" 4ch-10us"));
        for (i, &(locked, free, logged)) in pairs.iter().enumerate() {
            let next = pairs[(i + 1) % pairs.len()];
            let (off, second, waited) = two_trials((locked, free), (next.0, next.1), (late, late));
            let still = STILL_KEPT.contains(&(view, i));
            let what =
                format!("{} visit {}: {} locked, {} free, then {} and {}", view, i + 1, locked, free, next.0, next.1);
            assert_eq!(second, logged && !late, "a second trial after a keep on the rate, {}", what);
            assert_eq!(off, Some(!suits && !still), "the choice, {}", what);
            assert!(!second || waited >= 2_000_000, "the second trial two seconds after: {} us, {}", waited, what);
            again += second as u32;
            off_later += (second && off == Some(true)) as u32;
        }
    }
    assert_eq!((again, off_later), (22, 4), "16 of 1 ch 1 us/div and the 6 tried again, 4 of those off");
    // the late pictures count in the second trial too: a free run that reads more but is late keeps the lock
    let (kept, faster) = ((4_674, 4_579), (4_660, 5_024));
    assert_eq!(two_trials(kept, faster, (false, false)).0, Some(true), "the second trial on time: off");
    assert_eq!(two_trials(kept, faster, (false, true)).0, Some(false), "the second trial's free run late: kept");
}

// Break it catches: a lock kept by its first trial, or its wait for the second, carried over to new settings (they
// would be decided by one trial, or stay locked until the old wait ends), or the wait shown as a lock still to be
// decided in the per-second line of the held reads (`cadence_log`), or settings left undecided without their final
// line, with the wrong one (left before the second trial while it ran) or with a second one after their choice. New
// settings while the lock waits for its second trial, and again while the second trial's free window runs: each runs
// both trials of its own, and the settings left log their one final line.
#[test]
fn new_settings_run_both_trials_of_their_own() {
    let mut c = plan::ReadCost::default();
    measured(&mut c, 1, 8);
    let (mut t, mut n) = (1_000_000, 0);
    let keeps = (4_674, 4_579);
    // the final line of settings left undecided, as the bench matches it (`the locked cadence is on/off`)
    let left = |c: &plan::ReadCost, when: &str| {
        let (l, f) = c.kept_once().expect("a first keep");
        let rates = format!("{} records a second locked, {} free", l / 1000, f / 1000);
        format!("the locked cadence is on for these settings ({}, left {} its second trial; #998)", rates, when)
    };
    while !matches!(c.trial, plan::Trial::Again(_)) {
        assert_eq!(c.left_undecided(), None, "no line before the first trial decided");
        trial_step(&mut c, 1, (&mut t, &mut n), keeps, false);
        assert!(c.off.is_none() && n < 1_000, "kept by the first trial, a second to come: {:?}", c.off);
    }
    assert_eq!((c.off, c.lock_off(), c.split(1, 30_800).0), (None, Some(false), 1), "locked while it waits");
    assert_eq!(c.left_undecided(), Some(left(&c, "before")), "settings left while it waits");
    // new settings during the wait: cold, then a first trial and a second of their own
    measured(&mut c, 2, 8);
    assert_eq!((c.off, c.trial), (None, plan::Trial::None), "new settings: nothing carried over");
    while !matches!(c.trial, plan::Trial::Free(..)) || c.kept_once().is_none() {
        trial_step(&mut c, 2, (&mut t, &mut n), keeps, false);
        assert!(c.off.is_none() && n < 1_000, "the second trial's free window: {:?}", c.off);
    }
    // and new settings in the second trial's free window: both trials again, the second turning the lock off
    assert_eq!(c.left_undecided(), Some(left(&c, "during")), "settings left in the second trial");
    measured(&mut c, 3, 8);
    assert_eq!((c.off, c.trial, c.kept_once()), (None, plan::Trial::None, None), "new settings again");
    let (mut seen_again, mut kept_at) = (false, None);
    while c.off.is_none() {
        let rates = if kept_at.is_some() { (4_660, 5_024) } else { keeps };
        trial_step(&mut c, 3, (&mut t, &mut n), rates, false);
        if !seen_again && matches!(c.trial, plan::Trial::Again(_)) {
            (seen_again, kept_at) = (true, Some(t));
        }
        assert!(n < 2_000, "trials that end");
    }
    assert_eq!((seen_again, c.off), (true, Some(true)), "kept by the first, off by the second");
    assert_eq!(c.left_undecided(), None, "decided: its line was the final one");
}
