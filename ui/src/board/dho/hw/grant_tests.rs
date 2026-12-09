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
        let mut m = Model { tscale: tscales().iter().position(|&t| t == 5e-9).unwrap(), ..Default::default() };
        for (c, ch) in m.ch.iter_mut().enumerate() {
            ch.on = c == 0;
        }
        f(&mut m);
        let want = settings(&m, false);
        let p = oos_hal::dho::seq::record_geometry(&want).unwrap();
        let scene = Scene {
            volts: Box::new(|_, _| 0.0),
            la: want.la.is_some().then(|| Box::new(|_| 0x1234u16) as Box<dyn Fn(f64) -> u16>),
            first_fs: 1_000_000_000,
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

// Break it catches (#998, the locked cadence's cut; a model of the unit, 2026-12-09: the measures of a view whose
// batches mostly wait never settled without them): a batch of the cut whose fill waits past its slot for its count
// read short of it, left out of the read's measure, or measured with its wait past the slot as part of its read. Ten
// granted, a trigger every 5 ms, the slot 40 ms after the call: the ring holds some seven at the slot, the fill waits
// for the ten, and the read measured is that of a batch of the same settings that kept its slot.
#[test]
fn a_cut_batch_waits_past_its_slot_for_its_count_and_its_read_is_measured() {
    let read = |cut: bool| {
        let mut r = Run::with_period(10, 5_000_000_000_000);
        plan::force_prearm(Some(false));
        r.workers.fund.store(true, Relaxed);
        r.workers.ledger.declare(Owner::Samples, 2);
        r.l.pass();
        r.workers.source_left.store(40_000_000 + plan::held_ns(), Relaxed);
        let stamp = r.l.armed.read.last_stamp();
        if cut {
            measured(&mut r.l.armed.read, stamp, 8);
            let k = r.l.armed.read.split(stamp, crate::pacing::period_ns() / 1000, 55).0;
            assert_eq!((k, r.l.armed.read.cut_of(stamp).map(|c| c.0)), (1, Some(1)), "cut, one batch a step");
        }
        let planned = r.l.armed.read.plan(stamp).1;
        r.l.pass();
        let count = r.l.batch.fresh.as_ref().map(|f| f.2).expect("read");
        (count, planned, r.l.armed.read.plan(stamp).1)
    };
    // not cut: read at the slot with what the ring holds; its read a record, the first measure of these settings
    let (n, _, alone) = read(false);
    assert!((6..=8).contains(&n), "the records at the slot: {}", n);
    let (n, before, after) = read(true);
    assert_eq!(n, 10, "the cut's count, past the slot");
    // the measure moves a quarter of the way to the read, its deviation with it: twice a quarter of the difference
    let want = (3 * before + alone) / 4 + 2 * before.abs_diff(alone) / 4;
    assert!(after.abs_diff(want) < 60_000, "measured {} ns a record, a read of {} ns: {}", after, alone, want);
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
    assert_eq!(c.ask(1, 30_000, (99, 99)), (plan::ReadCost::COLD_US, 0, u32::MAX, 1), "cold");
    // a fill of 10 ms and a read of 15 ms: 25 ms, less twice the least fill
    c.took(1, 15_000, 30, 10_000);
    assert_eq!(c.ask(1, 30_000, (99, 99)), (500, 25_000 - 2 * plan::FILL_MIN_US, u32::MAX, 1), "no way measured yet");
    assert_eq!(c.ask(2, 30_000, (99, 99)).1, 0, "other settings");
    let mut long = plan::ReadCost::default();
    long.took(1, 15_000, 30, 40_000);
    assert_eq!(long.ask(1, 30_000, (99, 99)).1, 30_000 - 2 * plan::FILL_MIN_US, "at most the step");
    // a frame of 0.7 ms: drawn with 0.9 ms left, not with less
    assert!(plan::helps(900, Some(700_000)) && !plan::helps(899, Some(700_000)));
    assert!(!plan::helps(1_000_000, None), "no cost measured: no drawing");
}

// Break it catches (#998, Dots Auto on the DHO924S: some 70 records a step read for 38 ms, each read later than the one
// before until a step lost its picture, 13 % of the steps late): a batch armed with every frame its plan allows
// whatever its read takes, a bound that leaves out the time from the read before to the fill's start or the least
// fill, or one before anything is measured.
#[test]
fn a_batch_arms_no_more_records_than_its_read_fits_in_the_step() {
    let mut c = plan::ReadCost::default();
    assert_eq!(c.frames(1, 30_800), u32::MAX, "cold: unbounded");
    // a read of 0.44 ms a record, 3 ms from the read before to the fill's start: (30.8 - 3 - 4) / 0.44 = 54
    c.took(1, 30_800, 70, 4_000);
    assert_eq!(c.frames(1, 30_800), u32::MAX, "the way to the fill not measured yet");
    c.prep(Some(3_000), 0);
    assert_eq!(c.frames(1, 30_800), 54);
    // a dearer read and a longer way bound it further: 0.455 ms a record and twice 15 us deviation, 4 ms to the fill:
    // (30.8 - 4 - 4) / 0.485 = 47
    c.took(1, 35_000, 70, 4_000);
    c.prep(Some(7_000), 0);
    assert_eq!(c.frames(1, 30_800), 47);
    // a read 10 ms past its slot: the next batch makes it up, (22.8 - 10) / 0.485 = 26
    c.prep(Some(4_000), 10_000);
    assert_eq!(c.frames(1, 30_800), 26);
    assert_eq!(c.frames(2, 30_800), u32::MAX, "other settings");
}

/// `ReadCost` after `n` clean held reads of a view like Dots On at the reference view as the cadence model has it
/// (stamp `stamp`): 26 records read in 15.6 ms (0.6 ms each), 1 ms from the read before to the fill, the ring from 0.6
/// ms after it at 0.2 ms a record, every record asked granted.
fn measured(c: &mut plan::ReadCost, stamp: u64, n: u32) {
    for _ in 0..n {
        c.took(stamp, 15_600, 26, 5_000);
        c.prep(Some(1_000), 0);
        c.ring(Some(600), 200_000);
        c.granted(26, (26, 1));
    }
}

// Break it catches (#998, the DHO924S on `f6d54bbd3`: pictures of 17 to 53 records at the reference view, SD 8.2 % on
// time, 64 and more steps short of their second batch): K and R chosen anew for every batch, from the last read's
// lateness, so that K flips on a near tie and R follows each read; a cut taken before `SETTLE` clean reads; K batches
// for a gain of a sixteenth; a cut bounded by the 4 MB plan where the step fits more; a cut that moves up, or not down
// on a short grant or reads past their slot in its first second, or down later (a settled view's pictures then
// change their count).
#[test]
fn the_settings_are_cut_once_and_the_cut_only_moves_down() {
    let mut c = plan::ReadCost::default();
    assert_eq!(c.split(1, 30_800, 55), (1, u32::MAX), "nothing measured: one batch, unbounded");
    measured(&mut c, 1, 7);
    // before the cut one batch a step as `frames`: (30.8 - 1 - 4) / 0.6 = 43
    assert_eq!((c.split(1, 30_800, 55), c.cut), ((1, 43), None), "seven clean reads: not cut yet");
    measured(&mut c, 1, 1);
    // a thirty-second to spare: one: the way (30.8 - 0.96 - 0.6) / 0.8 = 36, the read (30.8 - 0.96 - 1 - 4) / 0.6 = 41;
    // two: the way (15.4 - 0.48 - 0.6) / 0.8 = 17 each
    assert_eq!(c.split(1, 30_800, 55), (1, 36), "the eighth: one batch of 36");
    // the cut holds whatever the reads after it: a read 10 ms past its slot, a dearer one
    c.took(1, 20_000, 26, 5_000);
    c.prep(Some(3_000), 10_000);
    assert!(c.frames(1, 30_800) < 36, "`frames` follows the last read");
    assert_eq!(c.split(1, 30_800, 55), (1, 36), "the cut does not");
    // in the first 32 reads after the cut, each fourth read past its slot by more than a quarter of the step lowers
    // the cut by a sixteenth; three are scatter, and one at a quarter is not past it by more
    for _ in 0..3 {
        c.kept_slot(1, (7_800, 36), 30_800);
    }
    c.kept_slot(1, (7_700, 36), 30_800);
    assert_eq!(c.split(1, 30_800, 55), (1, 36), "three late reads and one at a quarter");
    c.kept_slot(1, (7_800, 36), 30_800);
    assert_eq!(c.split(1, 30_800, 55), (1, 34), "the fourth: 36 - 2");
    // the count goes on from the cut, not from its lowering: after read 32 the held step takes what is late
    for _ in 0..26 {
        c.kept_slot(1, (0, 34), 30_800);
    }
    for _ in 0..10 {
        c.kept_slot(1, (30_000, 34), 30_800);
    }
    assert_eq!(c.split(1, 30_800, 55), (1, 34), "one late read in the first 32, ten after them");
    // a grant short of the cut: a sixteenth below it, one short picture and then the same records again
    c.granted(32, (34, 1));
    assert_eq!(c.split(1, 30_800, 55), (1, 30), "32 granted: 30");
    c.granted(34, (34, 1));
    assert_eq!(c.split(1, 30_800, 55), (1, 30), "a full grant does not raise it");
    // other settings: cold, cut anew
    assert_eq!(c.split(2, 30_800, 55), (1, u32::MAX));
    c.took(2, 15_600, 26, 5_000);
    assert_eq!(c.cut_of(2), None, "new settings: not cut");
    // bound by the 4 MB plan (26): two of 17 carry 34, more than 26 by more than an eighth
    let mut planned = plan::ReadCost::default();
    measured(&mut planned, 1, 8);
    assert_eq!(planned.split(1, 30_800, 26), (2, 17), "two of 17 against one of 26");
    // a near tie (one of 33 against two of 17, 34: less than an eighth) is one batch
    let mut tie = plan::ReadCost::default();
    measured(&mut tie, 1, 8);
    assert_eq!(tie.split(1, 30_800, 33), (1, 33), "a near tie: one");
    // the workers grant 30 a step: one of 30
    let mut drawn = plan::ReadCost::default();
    measured(&mut drawn, 1, 8);
    drawn.granted(30, (40, 1));
    assert_eq!(drawn.split(1, 30_800, 55), (1, 30), "the workers' grant");
}

// Break it catches (review of #1022 at e90140c37, R stuck low while the settings stay): a cut lowered by a short grant
// (measurements on, a burst of screenshots) that stays low once the workers' view moves on (measurements off), until
// the settings change; a cut taken anew while the view stays (a steady run's pictures would change their count); a
// cut lowered by reads short of its records (a trigger that paused or a signal unplugged in the first second after
// the cut), which held R at some 0.6 of itself for as long as the settings stayed.
#[test]
fn a_cut_lowered_by_a_transient_comes_back_with_a_new_view_and_short_reads_lower_none() {
    let mut c = plan::ReadCost::default();
    c.view(Some(1));
    measured(&mut c, 1, 8);
    assert_eq!(c.split(1, 30_800, 55), (1, 36), "cut");
    // the same view: an admission each batch leaves the cut as it is
    c.view(Some(1));
    assert_eq!(c.split(1, 30_800, 55), (1, 36), "the same view: the cut stands");
    // measurements on (a new view): their cost shortens the grant, the cut follows it down
    c.view(Some(2));
    c.granted(26, (26, 1));
    assert_eq!(c.split(1, 30_800, 55), (1, 36), "cut anew under the new view: as before from the same measures");
    c.granted(24, (36, 1));
    assert_eq!(c.split(1, 30_800, 55), (1, 23), "short grant: 24 less a sixteenth");
    c.granted(23, (23, 1));
    assert_eq!(c.split(1, 30_800, 55), (1, 23), "a full grant does not raise it");
    // measurements off (the view moves on again): cut anew, from the next grant
    c.view(Some(3));
    assert_eq!(c.cut, None, "not cut until the next grant");
    assert_eq!(c.split(1, 30_800, 55).0, 1);
    c.granted(36, (36, 1));
    assert_eq!(c.split(1, 30_800, 55), (1, 36), "back to the cut of the settings");
    // a trigger that pauses in the first second after the cut: reads short of 36, far past their slot, lower nothing
    for _ in 0..8 {
        c.kept_slot(1, (30_000, 12), 30_800);
    }
    assert_eq!(c.split(1, 30_800, 55), (1, 36), "reads short of the cut's records are the trigger's");
    // reads of the cut's count past their slot still lower it in its first second
    for _ in 0..4 {
        c.kept_slot(1, (30_000, 36), 30_800);
    }
    assert_eq!(c.split(1, 30_800, 55), (1, 34), "four whole reads late: 36 - 2");
    // new settings keep the view's generation: no cut is dropped by the first admission after them
    c.took(2, 15_600, 26, 5_000);
    c.view(Some(3));
    measured(&mut c, 2, 8);
    assert_eq!(c.split(2, 30_800, 55), (1, 36), "the new settings cut once");
    c.view(Some(3));
    assert_eq!(c.cut_of(2), Some((1, 36)));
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
        let k = c.split(1, 30_800, 50).0;
        assert_eq!(k == 0, off, "{} records a batch: {:?}", records, (k, c.off));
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
    assert_eq!(c.split(1, 30_800, 55), (0, u32::MAX), "one record a batch: off");
    for _ in 0..100 {
        assert_eq!(c.split(1, 30_800, 55), (0, u32::MAX), "off for its settings, every admission");
    }
    // new settings: one batch a step, cold, aimed (its admission gets a source, its fill is held and measured)
    let (_, _, most, per_step) = c.ask(2, 30_800, (55, 55));
    assert_eq!((per_step, most), (1, u32::MAX), "new settings: cold, not off");
    measured(&mut c, 2, 8);
    assert_eq!(c.split(2, 30_800, 55), (1, 36), "and cut once measured");
    assert_eq!(c.off, Some(false));
}

/// `ReadCost` after `n` clean held reads of 140 records of a view like 1 ch 1 us/div Auto on the DHO924S (stamp
/// `stamp`): 125 us a record read, `prep_us` from the read before to the fill, the ring from 0.1 ms after it at 20 us a
/// record, every record asked granted; the unlocked plan 140 (one 4 MB read), the lift 448.
fn us1(c: &mut plan::ReadCost, stamp: u64, prep_us: u64, n: u32) -> (u32, u32) {
    let mut kr = (0, 0);
    for _ in 0..n {
        c.took(stamp, 17_500, 140, 5_000);
        c.prep(Some(prep_us), 0);
        c.ring(Some(100), 20_000);
        c.granted(140, (140, 1));
        let (_, _, most, k) = c.ask(stamp, 30_770, (448, 140));
        kr = (k, most);
    }
    kr
}

// Break it catches (#998, the DHO924S on `6071f7813`: 1 ch 1 us/div cut to 128 records a step after 1 ch 5 ns/div in
// one run of oos-ui, 177 after a SINGLE): the cut bounded by the most the workers granted before it, which the
// batches before the cut ask for at most the 4 MB plan (140), once a grant had been short; a grant that does not
// measure the workers (a new view's first, before any cost: their legal minimum; a fresh arm's, less the backlog)
// taken as their bound, or lowering the cut; a bound that a grant of as many or more does not clear.
#[test]
fn the_cut_is_bound_by_the_workers_measured_not_by_the_batches_asked_before_it() {
    // after the first read, a grant that does not measure the workers (a new view's legal minimum, a fresh arm's less
    // the backlog), then every record of the plan's 140
    let mut c = plan::ReadCost::default();
    us1(&mut c, 1, 800, 1);
    c.grant(5, (140, 1), false);
    us1(&mut c, 1, 800, 7);
    // the read (30.77 - 0.96 - 0.8 - 4) / 0.125 = 200, the way (30.77 - 0.96 - 0.1) / 0.145 = 204
    assert_eq!(c.cut, Some((1, 200)), "the read's bound, not the plan's 140");
    assert_eq!(c.off, Some(false), "200 of some 211 unlocked: kept");
    // the same with the first grant measuring them: a grant of 140 after it clears it
    let mut m = plan::ReadCost::default();
    us1(&mut m, 1, 800, 1);
    m.grant(5, (140, 1), true);
    assert_eq!(m.bound(), 5);
    us1(&mut m, 1, 800, 7);
    assert_eq!((m.bound(), m.cut), (0, Some((1, 200))), "cleared by a full grant of more");
    // a fresh arm's grant less the backlog neither bounds nor lowers the cut
    c.grant(100, (200, 1), false);
    assert_eq!((c.bound(), c.cut_of(1)), (0, Some((1, 200))), "the backlog's grant");
    // one that measures them lowers it to a sixteenth below, and bounds it until a full grant of as many
    c.grant(190, (200, 1), true);
    assert_eq!((c.bound(), c.cut_of(1)), (190, Some((1, 179))), "190 granted: 179");
    c.grant(179, (179, 1), true);
    assert_eq!(c.bound(), 190, "a full grant of fewer keeps the bound");
    c.grant(190, (190, 1), true);
    assert_eq!(c.bound(), 0, "one of as many clears it");
    // measured short before the cut: the cut is the workers'
    let mut w = plan::ReadCost::default();
    us1(&mut w, 1, 800, 7);
    w.grant(190, (200, 1), true);
    assert_eq!(us1(&mut w, 1, 800, 1), (1, 190), "the workers' 190, kept: all an unlocked cadence draws");
}

// Break it catches (#998, the DHO924S on `6071f7813`): a grant without a target (a new view's first, before any cost)
// taken as the workers' bound on the cut, or a grant aimed at a step and armed ahead, their whole share, not taken.
// Ten granted of the plan's more, a trigger every millisecond.
#[test]
fn only_an_aimed_grant_armed_ahead_or_in_place_bounds_the_cut() {
    let bound = |aimed: bool, prearm: bool| {
        let mut r = Run::with_period(10, 1_000_000_000_000);
        plan::force_prearm(Some(prearm));
        r.workers.fund.store(true, Relaxed);
        r.workers.ledger.declare(Owner::Samples, 2);
        r.workers.source_left.store(if aimed { 40_000_000 + plan::held_ns() } else { 0 }, Relaxed);
        for _ in 0..3 {
            r.l.pass();
        }
        r.l.armed.read.bound()
    };
    assert_eq!(bound(false, true), 0, "no target, armed ahead: no measure");
    assert_eq!(bound(false, false), 0, "no target, fresh in the place of one armed ahead: no measure");
    assert_eq!(bound(true, true), 10, "aimed, armed ahead: the workers' 10");
    assert_eq!(bound(true, false), 10, "aimed, fresh in the place of one armed ahead: the workers' 10");
}

// Break it catches (#998, the owner's rule of 2026-12-09: the lock costs up to some 7 % of the records a second,
// not more; the DHO924S on `6071f7813`: 1 ch 1 us/div Auto 39 % and Dots 30 % below main locked): a dense cut kept
// where it reads under 93 % of an unlocked cadence; a cut left off where it reads more, or where the workers, measured,
// bound the unlocked cadence as much; the reference view's few records a picture (30 and 47) left off for what they
// cost; a cut lowered below the rule kept; the decision taken again at every admission (flapping) or kept for the next
// settings.
#[test]
fn a_dense_cut_that_costs_more_than_the_rule_leaves_the_lock_off_for_its_settings() {
    // 1 x 176 (prep 3.7 ms) against some 211 unlocked (140 in 0.1 + 140 x 0.145 ms): 83 %, off
    let mut c = plan::ReadCost::default();
    assert_eq!(us1(&mut c, 1, 3_700, 8), (0, u32::MAX), "off at the cut");
    assert_eq!((c.cut, c.off), (Some((1, 176)), Some(true)));
    for _ in 0..100 {
        c.granted(140, (140, 1));
        assert_eq!(c.ask(1, 30_770, (448, 140)).3, 0, "off for its settings, every admission");
    }
    // new settings decide anew: cold, aimed, one batch a step
    assert_eq!(c.ask(2, 30_770, (448, 140)).3, 1, "new settings: not off");
    // 1 x 200 (prep 0.8 ms): 95 %, kept
    let mut on = plan::ReadCost::default();
    assert_eq!(us1(&mut on, 1, 800, 8), (1, 200), "kept at 95 %");
    // lowered by its reads past their slot to 1 x 188, 89 %: off, once
    for _ in 0..3 {
        on.kept_slot(1, (30_000, 200), 30_770);
    }
    assert_eq!(on.ask(1, 30_770, (448, 140)).3, 1, "three late reads: kept");
    on.kept_slot(1, (30_000, 200), 30_770);
    assert_eq!((on.cut_of(1), on.off), (None, Some(true)), "lowered to 188 of some 211: off");
    assert_eq!(on.ask(1, 30_770, (448, 140)).3, 0);
    // the workers bound the unlocked cadence as much (measured: 190 a step): 1 x 178 (prep 3.5 ms) is 94 % of it,
    // kept, where it is 84 % of the 211 the read allows; a grant less the backlog after it lowers nothing
    let mut drawn = plan::ReadCost::default();
    us1(&mut drawn, 1, 3_500, 7);
    drawn.grant(190, (200, 1), true);
    assert_eq!(us1(&mut drawn, 1, 3_500, 1), (1, 178), "178 of the workers' 190");
    drawn.grant(150, (178, 1), false);
    assert_eq!(drawn.split(1, 30_770, 448), (1, 178), "the backlog's grant");
    // a picture of fewer than `DENSE` records (prep 18 ms: 1 x 62, 29 % of the unlocked): kept for its evenness
    let mut few = plan::ReadCost::default();
    assert_eq!(us1(&mut few, 1, 18_000, 8), (1, 62), "the reference view's kind: kept whatever it costs");
}

// Break it catches (#998, the locked cadence's records a step): a cut bounded by the 4 MB of one read where the frame
// ring holds more (1 ch 1 us/div: 140 a step locked, 4,541 a second on the DHO924S against main's 6,763), or a lift of
// a plan another bound sets (SINGLE, the frame ring itself).
#[test]
fn a_locked_batch_is_bound_by_the_frame_ring_not_by_one_read() {
    let s = oos_hal::dho::seq::Settings { tdiv: 1e-6, ..Default::default() };
    let p = oos_hal::dho::hz::prep(1, oos_hal::dho::seq::tdiv_fs(s.tdiv), 0, 0);
    let b = plan::batch_plan(&s, &p);
    let fb = oos_hal::dho::seq::frame_bytes(&b, &p);
    assert!(b.frames as usize * fb <= 4_000_000 && b.frames < p.max_frames, "the plan: one read, {}", b.frames);
    assert_eq!(plan::lifted(&b, &p), p.max_frames.min(1000), "the lift: the frame ring");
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
        c.granted(400, (1_000, 1));
        let (k, _) = c.split(3, 30_800, 1_000);
        assert_eq!(k == 0, i >= 8, "read {}: the lock off from the eighth clean read on", i);
        t = first + 5_000 + 1_100;
        c.read_end(3, t);
    }
    // Dots On, bound by the 4 MB read: kept
    let mut on = plan::ReadCost::default();
    steady(&mut on, 1, 1_000_000, 20);
    on.granted(26, (26, 1));
    assert_ne!(on.split(1, 30_800, 26).0, 0, "the reference view stays locked");
}

// Break it catches: the board asking for more batches a step than the workers aim at one (`Ledger::step_for` clamps K).
#[test]
fn the_board_and_the_workers_bound_k_alike() {
    assert_eq!(plan::PER_STEP_MAX as u64, crate::drawpipe::ledger::PER_STEP_MAX);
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
