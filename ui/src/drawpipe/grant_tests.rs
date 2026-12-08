// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The admission of a batch from the one ledger (draw-pipeline plan, step 3b, the first part of `whole_path_fits`):
//! the ceiling from the step period, a record's cost and the backlog, what declines, and the reservation that funds a
//! batch's buffer before its arm. Time and events are injected: periods and costs are arguments, the readers' charges
//! and the deliveries are explicit steps; no worker thread and no wall clock. The step clock is a test's own, its time
//! injected (`Steps::set_now`).

use super::ledger::{ceiling, target, Ledger, Owner};
use super::record::{Record, Stage};
use super::*;
use crate::board::pipe::{Ask, Workers};
use crate::pacing::{Snapshot, Steps};

/// A read-out buffer of `frames` empty frames of one byte.
struct Raw(usize);

impl RawBatch for Raw {
    fn bytes(&self) -> &[u8] {
        &[0; 1024][..self.0]
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

/// A pipe without worker threads and its own counters, its view published, its pool of three declared.
fn pipe() -> (Pipe, &'static Counters) {
    let c: &'static Counters = Box::leak(Box::default());
    let pipe = Pipe::start(0, false, c);
    pipe.set_view(Some(&Model::default()), 970, 448);
    pipe.declare_pool(3);
    (pipe, c)
}

/// The board's ask for a batch of `cap` frames, the legal minimum five, a pool of `pool`, a source of no time.
fn ask(cap: u32, pool: usize, ahead: bool) -> crate::board::pipe::Ask {
    let source = Some(crate::board::pipe::Source { record_ns: 0, fill_ns: 0 });
    crate::board::pipe::Ask { cap, floor: 5, pool, ahead, source, bytes: 0 }
}

/// `frames` acquired records fed as one batch, with `reserved` (None: charged as it is lent); the batch while the
/// caller holds it keeps its buffer with the readers.
fn feed(pipe: &Pipe, c: &Counters, frames: usize, reserved: Option<ledger::Reservation>) -> Option<Arc<Batch>> {
    c.acquire(frames as u64);
    let decode: DecodeInto = Arc::new(|_: &[u8], _: &mut Frame| {});
    pipe.feed_reserved(Box::new(Raw(frames)), (1, 0, frames, 0, 0), None, decode, None, reserved)
}

// Break it catches: a ceiling on a fixed 33 ms instead of the step's period, one that ignores what the workers still
// have to claim, one beyond the plan, or a cost of another view kept (4 workers at 0.625 ms a record draw 213 in a
// 33.3 ms step, 197 in the 30.8 ms step of the flip clock).
#[test]
fn the_ceiling_is_a_steps_work_less_the_backlog() {
    let (timer, flip) = (33_333_000, 30_800_000);
    let at = |period, cost, backlog| ceiling(1000, 5, 4, period, cost, backlog);
    assert_eq!([at(timer, Some(625_000), 0), at(flip, Some(625_000), 0)], [Some(213), Some(197)]);
    assert_eq!([at(timer, Some(625_000), 100), at(timer, Some(1_250_000), 6)], [Some(113), Some(100)]);
    assert_eq!(ceiling(100, 5, 4, timer, Some(625_000), 0), Some(100), "never beyond the plan");
    assert_eq!(at(timer, None, 0), Some(5), "nothing comparable measured: the legal minimum");
    assert_eq!(at(timer, None, 300), Some(5), "nothing comparable measured: the legal minimum, whatever the backlog");
    assert_eq!((ceiling(3, 5, 4, timer, None, 0), ceiling(0, 5, 4, timer, None, 0)), (Some(3), None));
    // what a record costs follows the view's batches by a quarter each, a new mapping starts over
    let mut cost = Cost::default();
    cost.note((1, None, 0), 8, 8 * 625_000);
    cost.note((1, None, 0), 4, 4 * 1_250_000);
    assert_eq!((cost.per_frame(1, None, 0), cost.per_frame(2, None, 0)), (Some(781_250), None));
    cost.note((2, None, 0), 2, 2 * 33_000_000);
    assert_eq!((cost.per_frame(1, None, 0), cost.per_frame(2, None, 0)), (None, Some(33_000_000)));
}

// Break it catches (draw-pipeline plan, step 3b): a batch admitted with a zero cap, with the workers' service exhausted
// by their backlog, or with a ceiling below the board's legal minimum while they still have work; or an idle pipe that
// never admits a view one step cannot hold, so it would never be armed and never measured again.
#[test]
fn a_zero_cap_an_exhausted_service_and_a_floor_above_the_ceiling_decline() {
    let p = 33_333_000;
    assert_eq!(ceiling(0, 5, 4, p, None, 0), None, "zero cap");
    assert_eq!(ceiling(1000, 5, 4, p, Some(625_000), 213), None, "the backlog takes the whole step");
    assert_eq!(ceiling(1000, 5, 4, p, Some(625_000), 500), None, "more than a step behind");
    assert_eq!(ceiling(1000, 5, 4, p, Some(625_000), 209), None, "four records left, the floor is five");
    assert_eq!(ceiling(1000, 5, 4, p, Some(625_000), 208), Some(5));
    // idle: the legal minimum, indivisible, finishes in a later step
    assert_eq!(ceiling(1000, 5, 4, p, Some(40_000_000), 0), Some(5));
    // a plan shorter than the floor arms as planned
    assert_eq!(ceiling(3, 5, 4, p, Some(625_000), 0), Some(3));
}

// Break it catches: an admission funded while the readers hold every buffer the board's pool allows (the batch would
// be read and left out for want of a buffer), its decision not published, a reservation that leaks its charge or
// cancels uncounted, or a blocked opportunity not counted.
#[test]
fn a_withheld_charge_funds_no_batch() {
    let (pipe, c) = pipe();
    let w: &dyn Workers = &pipe;
    let ledger = pipe.pool.ledger().clone();
    let held: Vec<_> = (0..2).map(|_| feed(&pipe, c, 4, None).expect("room")).collect();
    assert!(w.admit(ask(300, 3, false)).is_none());
    assert_eq!((ledger.decision(), ledger.refused(Owner::Samples)), ((300, 0), 1));
    w.blocked();
    assert_eq!(ledger.admissions(), (1, 0));
    // one reader done: the next batch is funded, its charge taken before the arm
    drop(held);
    let (n, r) = w.admit(ask(300, 3, false)).expect("a buffer is back");
    assert_eq!((n, ledger.decision(), ledger.charged(Owner::Samples)), (5, (300, 5), 1), "nothing measured: five");
    // a cut before the read (STOP, new settings, a disarm): cancelled once, the charge back
    drop(r);
    assert_eq!((ledger.admissions(), ledger.charged(Owner::Samples), ledger.failed()), ((1, 1), 0, 0));
}

// Break it catches: the buffer of a reserved batch charged a second time as it is lent (the readers' bound would refuse
// it, and its records would be left out although the batch was funded), or a batch admitted beyond the pool.
#[test]
fn a_reserved_batch_lends_its_buffer_with_the_charge_reserved_before_its_arm() {
    let (pipe, c) = pipe();
    let w: &dyn Workers = &pipe;
    let ledger = pipe.pool.ledger().clone();
    // a pool of two: one buffer to read into, one for the readers
    let (_, r) = w.admit(ask(10, 2, false)).expect("room");
    assert!(w.admit(ask(10, 2, false)).is_none(), "the readers' one buffer is reserved");
    let r = r.into_any().and_then(|r| r.downcast::<ledger::Reservation>().ok()).map(|r| *r);
    let b = feed(&pipe, c, 6, r).expect("funded before its arm");
    assert_eq!((ledger.charged(Owner::Samples), ledger.admissions(), c.by_cause().1), (1, (0, 0), 0));
    // a batch without one finds the readers' bound full
    assert!(feed(&pipe, c, 6, None).is_none());
    assert_eq!(c.by_cause().0[Cause::NoBuffer as usize], 6);
    assert!(w.take_buffer().is_some(), "its buffer straight back for the next read");
    drop(b);
    assert_eq!((ledger.charged(Owner::Samples), ledger.charged(Owner::Transport)), (0, 1));
}

// Break it catches (draw-pipeline plan, step 3b, `whole_path_fits`, reservation and delivery): the host case of ten
// armed and one read (hal/tests/idle_during_ring_fill.rs, `without_work_the_wait_is_unchanged`) cancelling its
// admission, keeping the nine places no record filled reserved until the batch is handed on, or leaving records out
// for them: sealed at delivery with one member, nine places given back at once, the batch of one not fed, its
// admission given back unused, nothing excluded. An empty delivery seals two empty sets.
#[test]
fn ten_armed_and_one_read_return_nine_places_unused() {
    let (pipe, c, _) = timed_pipe();
    let ledger = pipe.pool.ledger().clone();
    let (n, r) = Workers::admit(&pipe, ask(10, 3, false)).expect("room");
    let mut board = r;
    assert_eq!((n, ledger.charged(Owner::Samples), ledger.reserved()), (10, 1, 10));
    // the read delivers one record: sealed with one member, the nine places back at once, before the batch moves on
    c.acquire(1);
    board.seal(1);
    board.seal(5);
    assert_eq!(ledger.reserved(), 1, "nine places back, once");
    let record = pipe_record(&mut board);
    assert_eq!(record.members(), Some((0..1, 10)));
    // the board queues it as the newest and gives the admission back
    board.unused();
    Counters::leave(&c.intake, 1);
    assert_eq!((ledger.charged(Owner::Samples), ledger.admissions(), ledger.failed()), (0, (0, 0), 0));
    assert_eq!((c.by_cause().1, c.in_flight(|| 0, 0).total(), ledger.reserved()), (0, 0, 0));
    // nothing delivered: no member, every place back, nothing acquired or left out
    let (_, mut empty) = Workers::admit(&pipe, ask(10, 3, false)).expect("room");
    empty.seal(0);
    assert_eq!((pipe_record(&mut empty).members(), ledger.reserved()), (Some((0..0, 10)), 0));
    empty.unused();
    assert_eq!((c.by_cause().1, ledger.admissions()), (0, (0, 0)));
}

/// The workers' record of the board's reservation `r`.
fn pipe_record(r: &mut crate::board::pipe::Reservation) -> Arc<Record> {
    let inner = std::mem::take(r).into_any().and_then(|x| x.downcast::<ledger::Reservation>().ok()).expect("ours");
    let record = inner.record().cloned().expect("a record");
    *r = crate::board::pipe::Reservation::new(inner);
    record
}

// Break it catches: an admission that does not follow what a record costs, the records the workers have not claimed,
// or a change of view (a view of another kind has no comparable cost: the legal minimum).
#[test]
fn the_admission_follows_cost_backlog_and_view() {
    let (pipe, c) = pipe();
    let ledger = pipe.pool.ledger().clone();
    let admit = |cap| Workers::admit(&pipe, ask(cap, 3, false)).map(|(n, _)| n);
    assert_eq!(admit(1000), Some(5), "nothing measured: the legal minimum");
    let gen = lock(&pipe.view).gen;
    // workers = 0 counts as one: one record of 33.333 ms / 100 a step's hundredth
    lock(&pipe.cost).note((gen, None, 0), 1, crate::pacing::period_ns() / 100);
    assert_eq!(admit(1000), Some(100));
    let b = feed(&pipe, c, 16, None).expect("room");
    assert_eq!((admit(1000), ledger.decision()), (Some(84), (1000, 84)));
    let mut m = Model::default();
    m.ch[1].on = true;
    pipe.set_view(Some(&m), 970, 448);
    assert_eq!(admit(1000), Some(5), "another view, nothing comparable: the legal minimum");
    drop(b);
    assert_eq!(admit(1000), Some(5));
    assert_eq!((ledger.charged(Owner::Samples), ledger.admissions().1), (0, 5));
}

// Break it catches (draw-pipeline plan, step 3b, `whole_path_fits`: record bytes across view changes): a new view's
// first grant taken from the plan instead of the last view's cost, that cost not scaled by the bytes of a record, or
// scaled across views of another kind (other channels, dots instead of lines, another acquisition mode, the zoom),
// where no sample is comparable and the smallest legal batch is tried.
#[test]
fn a_new_views_first_grant_scales_the_last_views_cost() {
    let (pipe, _) = pipe();
    let admit = |bytes| Workers::admit(&pipe, Ask { bytes, ..ask(1000, 3, false) }).map(|(n, _)| n);
    let kind = || lock(&pipe.view).view.as_deref().map(Kind::of);
    // the view measured: 100 records a step with records of 4000 bytes
    let gen = lock(&pipe.view).gen;
    lock(&pipe.cost).note((gen, kind(), 4000), 1, crate::pacing::period_ns() / 100);
    assert_eq!(admit(4000), Some(100));
    // a new mapping of the same kind (another delay): its records twice as long cost twice as much, half as long half
    let m = Model { delay: 1e-6, ..Default::default() };
    pipe.set_view(Some(&m), 970, 448);
    assert_ne!(lock(&pipe.view).gen, gen);
    assert_eq!((admit(8000), admit(2000), admit(4000)), (Some(50), Some(200), Some(100)));
    assert_eq!(admit(0), Some(5), "the record's bytes not known: the legal minimum");
    // another kind: nothing comparable, the legal minimum (Dots On draws dots; the default Auto draws lines, as Off)
    let kinds: [fn(&mut Model); 3] =
        [|m| m.ch[1].on = true, |m| m.acq = AcqMode::Average, |m| m.dots = crate::model::Dots::On];
    for change in kinds {
        let mut other = m.clone();
        change(&mut other);
        pipe.set_view(Some(&other), 970, 448);
        assert_eq!(admit(4000), Some(5), "{:?}", kind());
    }
    pipe.set_view_zoom(Some(&m), 970, 448, Some((&m, 970, 200)));
    assert_eq!(admit(4000), Some(5), "the zoom draws every record a second time");
    // measured under the new view: its own cost from then on
    let gen = lock(&pipe.view).gen;
    lock(&pipe.cost).note((gen, kind(), 4000), 1, crate::pacing::period_ns() / 10);
    assert_eq!(admit(4000), Some(10));
}

// Break it catches: a view whose picture or zoom draws at another cost taken as comparable to the last one measured,
// its first grant scaled from a cost that does not fit: the picture resized, or with the zoom on its channels, its time
// base or its size changed while the main view stays the same.
#[test]
fn a_view_with_another_picture_or_zoom_is_not_comparable() {
    let (pipe, _) = pipe();
    let admit = |bytes| Workers::admit(&pipe, Ask { bytes, ..ask(1000, 3, false) }).map(|(n, _)| n);
    let kind = || lock(&pipe.view).view.as_deref().map(Kind::of);
    let m = Model::default();
    let z = Model { tscale: m.tscale.saturating_sub(1), ..m.clone() };
    pipe.set_view_zoom(Some(&m), 970, 448, Some((&z, 970, 200)));
    let gen = lock(&pipe.view).gen;
    lock(&pipe.cost).note((gen, kind(), 4000), 1, crate::pacing::period_ns() / 10);
    // the same picture and zoom under a new mapping (another delay): comparable, scaled by the bytes
    let moved = Model { delay: 1e-6, ..m.clone() };
    pipe.set_view_zoom(Some(&moved), 970, 448, Some((&z, 970, 200)));
    assert_ne!(lock(&pipe.view).gen, gen);
    assert_eq!(admit(2000), Some(20));
    let mut z_ch = z.clone();
    z_ch.ch[1].on = true;
    let z_wide = Model { tscale: z.tscale + 1, ..z.clone() };
    let others: [(usize, usize, &Model, usize, usize); 5] = [
        (800, 448, &z, 970, 200),
        (970, 300, &z, 970, 200),
        (970, 448, &z_ch, 970, 200),
        (970, 448, &z_wide, 970, 200),
        (970, 448, &z, 970, 120),
    ];
    for (w, h, zm, zw, zh) in others {
        pipe.set_view_zoom(Some(&moved), w, h, Some((zm, zw, zh)));
        assert_eq!(admit(4000), Some(5), "{:?}", kind());
    }
}

// Break it catches: a ledger whose admissions do not reach the board's view of them (`board::pipe::Reservation`):
// one read and not fed, given back unused, counted as a cancellation.
#[test]
fn the_boards_reservation_goes_back_unused_or_cancelled() {
    let l = Ledger::new();
    l.declare(Owner::Samples, 2);
    l.declare(Owner::Retained, 2);
    let mut board = (0..2).map(|_| crate::board::pipe::Reservation::new(Box::new(l.reserve(7).expect("room"))));
    board.next().expect("one").unused();
    drop(board.next());
    assert_eq!((l.charged(Owner::Samples), l.admissions()), (0, (0, 1)));
}

// Break it catches (unit acceptance of #912): a batch armed ahead charged at its prearm, while the batch before still
// holds its readers' place (the prearm declined, arm and fill no longer overlapping the drawing), or shortened by the
// unclaimed frames at its prearm, although the readers' places already bound its backlog to the batch fed before it.
#[test]
fn a_batch_armed_ahead_counts_no_backlog_and_is_funded_before_its_read() {
    let (pipe, c) = pipe();
    let ledger = pipe.pool.ledger().clone();
    let gen = lock(&pipe.view).gen;
    lock(&pipe.cost).note((gen, None, 0), 1, crate::pacing::period_ns() / 100);
    let held = feed(&pipe, c, 16, None).expect("room");
    let admit = |ahead| Workers::admit(&pipe, ask(1000, 3, ahead));
    assert_eq!(admit(false).map(|(n, _)| n), Some(84), "fresh: the backlog counts");
    let (n, mut ahead) = admit(true).expect("admitted");
    assert_eq!((n, ledger.charged(Owner::Samples)), (100, 1), "ahead: the full step, nothing charged yet");
    // funded before its read: a place for its buffer, then none for another
    assert!(ahead.fund());
    let (_, mut third) = admit(true).expect("admitted");
    assert!(!third.fund(), "the readers' two places taken");
    drop(third);
    assert_eq!((ledger.charged(Owner::Samples), ledger.admissions()), (2, (0, 2)));
    drop((ahead, held));
    assert_eq!((ledger.charged(Owner::Samples), ledger.admissions(), ledger.failed()), (0, (0, 3), 0));
}

/// One millisecond (ns).
const MS: u64 = 1_000_000;

// Break it catches (draw-pipeline plan, step 3b, original target: the two timer examples): a target chosen by the time
// left in the step instead of the start cutoff (work done 1 ms after the next start waits for the step after it), a
// step skipped when the work fits, a target without a published step clock, or the flip clock's period ignored.
#[test]
fn the_target_is_the_earliest_step_whose_start_takes_the_work() {
    let (now, p) = (100 * MS, 33_333_333);
    let timer = Snapshot { step: 40, next_ns: now + MS, period_ns: p };
    assert_eq!(target(timer, now, 2 * MS), Some(42), "2 ms before the merge, 1 ms left: S+2");
    assert_eq!(target(timer, now, MS / 2), Some(41), "0.5 ms: S+1");
    assert_eq!(target(timer, now, MS), Some(41), "done right at the start: S+1");
    assert_eq!(target(timer, now, MS + p + 1), Some(43), "past the start of S+2: S+3");
    let flip = Snapshot { period_ns: 30_800_000, ..timer };
    assert_eq!(target(flip, now, MS + 31 * MS), Some(43), "the flip clock's shorter step");
    let overdue = Snapshot { next_ns: now - 5 * MS, ..timer };
    assert_eq!(target(overdue, now, 0), Some(42), "the next start already passed: the one after it");
    assert_eq!(target(Snapshot { next_ns: 0, ..timer }, now, 0), None, "no step clock published");
}

/// `pipe()` with its own step clock at step 10, the next step 1 ms away, the timer's period; its view's cost 10 us a
/// record.
fn timed_pipe() -> (Pipe, &'static Counters, &'static Steps) {
    let (mut pipe, c) = pipe();
    let steps: &'static Steps = Box::leak(Box::new(Steps::new()));
    steps.set_now(100 * MS);
    steps.publish(Snapshot { step: 10, next_ns: 101 * MS, period_ns: 33_333_333 });
    pipe.steps = steps;
    let gen = lock(&pipe.view).gen;
    lock(&pipe.cost).note((gen, None, 0), 1, 10_000);
    (pipe, c, steps)
}

// Break it catches (draw-pipeline plan, step 3b, `late_batch_keeps_target`, its first part): a target that ignores the
// board's source time, the workers' backlog or the records reserved before it; a target renumbered by later steps or
// reads; a merge after its target not counted late, or counted with the wrong slip, or a merge in time counted; a late
// read not named.
#[test]
fn an_admission_freezes_its_target_and_a_late_merge_counts_its_slip() {
    let (pipe, c, steps) = timed_pipe();
    let ledger = pipe.pool.ledger().clone();
    let admit = |cap, record_ns, ahead| {
        let source = Some(crate::board::pipe::Source { record_ns, fill_ns: 0 });
        let ask = crate::board::pipe::Ask { source, ..ask(cap, 3, ahead) };
        Pipe::admit(&pipe, ask).expect("admitted").1
    };
    // 50 records at 10 us: 0.5 ms before the merge, the next start 1 ms away
    let mut a = admit(50, 0, false);
    assert_eq!((a.steps(), ledger.reserved()), ((10, Some(11)), 50));
    // a record of 1.5 ms on top: past the start of step 11 (that admission dropped at once: one cancellation)
    assert_eq!(admit(50, 1_500_000, false).steps(), (10, Some(12)));
    // the records reserved before (a's 50) and the backlog fed (16) come first: 50 + 16 + 50 records, 1.16 ms
    let fed = feed(&pipe, c, 16, None).expect("room");
    let b = admit(50, 0, true);
    assert_eq!((b.steps(), ledger.reserved()), ((10, Some(12)), 100));
    // later steps, a late read: the targets stay
    steps.set_now(140 * MS);
    steps.publish(Snapshot { step: 12, next_ns: 168 * MS, period_ns: 33_333_333 });
    assert_eq!((a.steps(), b.steps()), ((10, Some(11)), (10, Some(12))));
    drop(fed);
    // a read (late), fed with its reservation and drawn; merged in step 13: two steps late, the read named
    crate::board::pipe::Reserved::read(&mut a);
    // records without samples, one a second apart: drawn as sparse records, nothing in the picture
    let decode: DecodeInto = Arc::new(|_: &[u8], f: &mut Frame| f.dt = 1.0);
    c.acquire(10);
    let fed = pipe.feed_reserved(Box::new(Raw(10)), (1, 0, 10, 0, 0), None, decode, None, Some(a)).expect("funded");
    assert_eq!((fed.record.as_ref().and_then(|r| r.target), ledger.reserved()), (Some(11), 50));
    let mut helper = Helper::default();
    while pipe.help(&mut helper) {}
    drop(fed);
    steps.publish(Snapshot { step: 13, next_ns: 201 * MS, period_ns: 33_333_333 });
    let mut ph = crate::wave::Phosphor::new(970, 448);
    let got = pipe.merge(&mut ph, None, &mut crate::wave::Renew::Keep, &mut [0; 4], &mut (0.0, 0.0));
    assert_eq!((got.frames, got.target, ledger.lateness()), (10, Some(11), (1, 2)));
    assert_eq!(ledger.late_by(), [1, 0, 0, 0, 0]);
    // b cut before its read: cancelled, its records no longer reserved
    drop(b);
    assert_eq!((ledger.reserved(), ledger.admissions().1), (0, 2));
    // a merge in its step, or without a target, is not late
    ledger.presented(Some(&Record::new((99, 12, 0), Some(13), [0; 5], steps)), 13);
    ledger.presented(None, 13);
    assert_eq!((ledger.lateness(), ledger.late_by()), ((1, 2), [1, 0, 0, 0, 0]));
}

// Break it catches (draw-pipeline plan, step 3b, proposed readings): deadlines not worked back from the target (the
// draw's at the target's start, the source's and the intake's the batch's drawing earlier, the merge's and the
// output's at its end), a late stage found out of dependency order, or a late publication named after a stage that
// was in time.
#[test]
fn the_stage_deadlines_work_back_from_the_target_and_the_first_late_stage_names_the_delay() {
    #[cfg(target_pointer_width = "64")]
    assert_eq!(std::mem::size_of::<Record>(), 160, "the layout the plan states");
    let at = Snapshot { step: 10, next_ns: 101 * MS, period_ns: 30 * MS };
    assert_eq!(Record::deadlines(at, 11, 2 * MS), [99 * MS, 99 * MS, 101 * MS, 131 * MS, 131 * MS]);
    assert_eq!(Record::deadlines(at, 13, 2 * MS)[2], 161 * MS, "two steps on: two periods later");
    let steps: &'static Steps = Box::leak(Box::new(Steps::new()));
    let r = Record::new((1, 10, 3), Some(11), Record::deadlines(at, 11, 2 * MS), steps);
    for (stage, t) in [(Stage::Source, 98), (Stage::Intake, 100), (Stage::Draw, 102)] {
        steps.set_now(t * MS);
        r.done(stage);
    }
    steps.set_now(103 * MS);
    r.done(Stage::Source);
    assert_eq!(r.completed(Stage::Source), Some(98 * MS), "the first completion stays");
    assert_eq!(r.published(11), None, "published in its step: not late");
    // the source in time, the intake and the drawing both late: the earlier of the two
    let late = Record::new((2, 10, 3), Some(11), Record::deadlines(at, 11, 2 * MS), steps);
    steps.set_now(98 * MS);
    late.done(Stage::Source);
    steps.set_now(103 * MS);
    late.done(Stage::Intake);
    late.done(Stage::Draw);
    assert_eq!(
        (late.published(12), late.first_late()),
        (Some((1, Stage::Intake)), Some(Stage::Intake)),
        "ties: the earlier"
    );
    let in_time = Record::new((3, 10, 3), Some(11), Record::deadlines(at, 11, 2 * MS), steps);
    steps.set_now(99 * MS);
    for stage in [Stage::Source, Stage::Intake, Stage::Draw] {
        in_time.done(stage);
    }
    assert_eq!(in_time.published(13), Some((2, Stage::Merge)), "nothing before it late: the merge");
}

// Break it catches: a batch split across drawers, which reaches more than one merge before the barrier, counted late,
// with its slip and first stage, at each merge; a later merge counting it late after an on-time first publication; or
// its first stage late renamed by a later merge.
#[test]
fn a_batch_is_accounted_at_its_first_publication_only() {
    let steps: &'static Steps = Box::leak(Box::new(Steps::new()));
    let at = Snapshot { step: 10, next_ns: 101 * MS, period_ns: 30 * MS };
    let ledger = Ledger::new();
    // late: its source and intake in time, its drawing late; published in step 12 and again in 13, counted once with
    // the first slip, under the first stage late
    let late = Record::new((1, 10, 0), Some(11), Record::deadlines(at, 11, 2 * MS), steps);
    steps.set_now(98 * MS);
    late.done(Stage::Source);
    late.done(Stage::Intake);
    steps.set_now(103 * MS);
    late.done(Stage::Draw);
    ledger.presented(Some(&late), 12);
    ledger.presented(Some(&late), 13);
    assert_eq!((ledger.lateness(), ledger.late_by()), ((1, 1), [0, 0, 1, 0, 0]));
    assert_eq!((late.first_late(), late.published(14)), (Some(Stage::Draw), None), "the first publication's stage");
    // published while its drawing is not due yet (the merge named), its drawing late after: the first stays
    let early = Record::new((3, 10, 0), Some(11), Record::deadlines(at, 11, 2 * MS), steps);
    steps.set_now(98 * MS);
    early.done(Stage::Source);
    early.done(Stage::Intake);
    assert_eq!(early.published(12), Some((1, Stage::Merge)));
    steps.set_now(103 * MS);
    early.done(Stage::Draw);
    assert_eq!((early.published(13), early.first_late()), (None, Some(Stage::Merge)));
    // on time: published in its step, then again after it, never counted late
    let on_time = Record::new((2, 10, 0), Some(11), Record::deadlines(at, 11, 2 * MS), steps);
    ledger.presented(Some(&on_time), 11);
    ledger.presented(Some(&on_time), 12);
    assert_eq!((ledger.lateness(), on_time.first_late()), ((1, 1), None));
}

/// Admits `cap` records on `pipe` now, and reads (source) and feeds (intake) them at once: their record and batch.
fn admit_and_feed(pipe: &Pipe, c: &Counters, cap: u32) -> (Arc<Record>, Arc<Batch>) {
    let source = Some(crate::board::pipe::Source { record_ns: 0, fill_ns: 0 });
    let (_, r) = Pipe::admit(pipe, crate::board::pipe::Ask { source, ..ask(cap, 3, false) }).expect("admitted");
    let rec = r.record().cloned().expect("a record");
    let mut board = crate::board::pipe::Reservation::new(Box::new(r));
    board.read();
    let r = board.into_any().and_then(|r| r.downcast::<ledger::Reservation>().ok()).map(|r| *r);
    let decode: DecodeInto = Arc::new(|_: &[u8], f: &mut Frame| f.dt = 1.0);
    let n = cap as usize;
    c.acquire(n as u64);
    let fed = pipe.feed_reserved(Box::new(Raw(n)), (1, 0, n, 0, 0), None, decode, None, r).expect("funded");
    (rec, fed)
}

/// The frame loop's merge into a picture of its own.
fn merge_once(pipe: &Pipe) -> Merged {
    let mut ph = crate::wave::Phosphor::new(970, 448);
    pipe.merge(&mut ph, None, &mut crate::wave::Renew::Keep, &mut [0; 4], &mut (0.0, 0.0))
}

// Break it catches (draw-pipeline plan, step 3c: the whole-batch barrier, a chunk delayed): a batch half drawn
// published before its last share is drawn, the picture renewed by a part of it, the other part published by a later
// merge; or the whole batch, once published after its target, not counted late once under the drawing.
#[test]
fn a_batch_is_published_whole_once_its_last_share_is_drawn() {
    let (pipe, c, steps) = timed_pipe();
    let ledger = pipe.pool.ledger().clone();
    let (rec, fed) = admit_and_feed(&pipe, c, 10);
    assert_eq!((rec.target, rec.deadline[2]), (Some(11), 101 * MS), "the draw due at step 11's start");
    // five drawn and staged, the other five claimed by a drawer that is still at them
    let mut helper = Helper::default();
    for _ in 0..5 {
        assert!(pipe.help(&mut helper));
    }
    pipe.help_done(&mut helper);
    let (r, lease) = fed.claim(5).expect("the last five");
    steps.set_now(168 * MS);
    steps.publish(Snapshot { step: 12, next_ns: 201 * MS, period_ns: 33_333_333 });
    // the step holds its picture: nothing of the batch is published
    let mut ph = crate::wave::Phosphor::new(970, 448);
    ph.map[0][7] = 3;
    let mut renew = crate::wave::Renew::Clear;
    let held = pipe.merge(&mut ph, None, &mut renew, &mut [0; 4], &mut (0.0, 0.0));
    assert_eq!((held, renew, ph.map[0][7]), (Merged::default(), crate::wave::Renew::Clear, 3), "the picture held");
    assert_eq!((rec.accounted(), ledger.lateness()), (false, (0, 0)));
    // the last share drawn and staged, the batch let go by its last holder: whole, published at once in one piece
    let v = pipe.view_now().0.expect("a view");
    let mut a = take_set(&pipe.mail, &mut None, &v).expect("a set");
    draw_range(&fed, &lease, r, &v, &mut a, &mut Frame::default(), c);
    drop(lease);
    drop(stage(&pipe.mail, fed.id, a, c));
    assert_eq!((rec.completed(Stage::Draw), merge_once(&pipe).frames), (Some(168 * MS), 0), "still held by the board");
    drop(fed);
    let got = merge_once(&pipe);
    assert_eq!((got.frames, got.target, rec.first_late()), (10, Some(11), Some(Stage::Draw)));
    assert_eq!((ledger.lateness(), ledger.late_by()), ((1, 1), [0, 0, 1, 0, 0]));
    assert_eq!(merge_once(&pipe), Merged::default(), "published once");
}

// Break it catches (draw-pipeline plan, step 3c: commit each batch once against its own target): two batches published
// by one merge accounted as one, against the earlier target only, or a batch admitted later not accounted at all.
#[test]
fn batches_merged_together_are_each_accounted_against_their_own_target() {
    let (pipe, c, steps) = timed_pipe();
    let ledger = pipe.pool.ledger().clone();
    let (a, fed_a) = admit_and_feed(&pipe, c, 10);
    let mut helper = Helper::default();
    for _ in 0..5 {
        assert!(pipe.help(&mut helper));
    }
    pipe.help_done(&mut helper);
    steps.set_now(168 * MS);
    steps.publish(Snapshot { step: 12, next_ns: 201 * MS, period_ns: 33_333_333 });
    assert_eq!(merge_once(&pipe).frames, 0, "a not whole yet");
    // b admitted in step 12 for step 13, drawn with the rest of a; both merged in step 16
    let (b, fed_b) = admit_and_feed(&pipe, c, 10);
    assert_eq!(b.target, Some(13));
    while pipe.help(&mut helper) {}
    drop((fed_a, fed_b));
    steps.set_now(300 * MS);
    steps.publish(Snapshot { step: 16, next_ns: 301 * MS, period_ns: 33_333_333 });
    let got = merge_once(&pipe);
    assert_eq!((got.frames, got.target), (20, Some(11)), "the earlier target of the two");
    assert_eq!((a.first_late(), b.first_late()), (Some(Stage::Draw), Some(Stage::Merge)));
    assert_eq!((ledger.lateness(), ledger.late_by()), ((2, 8), [0, 0, 1, 1, 0]), "a five steps late, b three");
}

// Break it catches (the maintainer's decision for step 3c: a due batch waiting for output capacity counts as Late):
// whole batches merged into a picture no output can take while every scan-out buffer is in use, or held without the
// wait counted, or not counted late once merged after their target.
#[test]
fn a_whole_batch_waits_for_the_output_and_counts_late() {
    let (pipe, c, steps) = timed_pipe();
    let ledger = pipe.pool.ledger().clone();
    // two outputs' scan-out buffers, all of them in use
    ledger.widen(Owner::Presentation, 3);
    let mut held: Vec<_> = (0..3).map(|_| ledger.charge(Owner::Presentation).expect("a free buffer")).collect();
    let (rec, fed) = admit_and_feed(&pipe, c, 10);
    let mut helper = Helper::default();
    while pipe.help(&mut helper) {}
    drop(fed);
    steps.set_now(140 * MS);
    steps.publish(Snapshot { step: 11, next_ns: 168 * MS, period_ns: 33_333_333 });
    assert_eq!((merge_once(&pipe), ledger.output_waits()), (Merged::default(), 1), "held for the output");
    // the flip retires a buffer: merged a step after its target, late under the merge
    held.pop().expect("a buffer").release();
    steps.publish(Snapshot { step: 12, next_ns: 201 * MS, period_ns: 33_333_333 });
    assert_eq!((merge_once(&pipe).frames, ledger.output_waits()), (10, 1));
    assert_eq!((rec.first_late(), ledger.lateness()), (Some(Stage::Merge), (1, 1)));
    // nothing to publish: no wait counted, whatever the output
    held.push(ledger.charge(Owner::Presentation).expect("the retired one"));
    assert_eq!((merge_once(&pipe), ledger.output_waits()), (Merged::default(), 1));
    held.into_iter().for_each(Charge::release);
}

// Break it catches (review of #952: the output's capacity read before the flips are retired): on the timer clock
// nothing read the panel's flip events between the GPU route's frame and the next step's merge, so the shown buffer,
// the one whose flip had completed (its event unread) and the one the helper fills read as every buffer in use, and
// the merge held whole batches every step for an output that had a free buffer. The normal order of the GPU route
// (`Device::gpu_frame`): frame N's layers to the helper into a charged buffer; frame N+1 collects it, flips it and
// charges the next one. The output's own read of the events is `drm::Display::retire`, before the step.
#[test]
fn a_flip_completed_before_the_step_frees_its_buffer_for_the_merge() {
    use crate::scanout::{Filler, Scanout};
    let (pipe, c, steps) = timed_pipe();
    let ledger = pipe.pool.ledger().clone();
    let mut panel = Scanout::new(3);
    panel.attach(Arc::new(ledger::Presentation(ledger.clone())));
    // the mode set shows the first picture; frame 1 to the helper; frame 2: frame 1 flipped, frame 2 to the helper
    let first = panel.charge(Filler::Cpu).expect("a free buffer");
    assert!(panel.show(first));
    let b1 = panel.charge(Filler::Helper(u64::MAX)).expect("frame 1");
    assert!(panel.queue(b1), "frame 1 flipped, its event to come");
    let b2 = panel.charge(Filler::Helper(u64::MAX)).expect("frame 2");
    let (rec, fed) = admit_and_feed(&pipe, c, 10);
    let mut helper = Helper::default();
    while pipe.help(&mut helper) {}
    drop(fed);
    steps.set_now(101 * MS);
    steps.publish(Snapshot { step: 11, next_ns: 134 * MS, period_ns: 33_333_333 });
    // frame 1's flip completed at the vblank after it, long before this step; its event not read yet
    assert!(ledger::output_full(&ledger), "the shown, the flipped and the filled buffer");
    // the step's start reads it (`Display::retire`): frame 1 shown, the buffer shown before it free
    panel.flipped();
    assert!(!ledger::output_full(&ledger));
    let got = merge_once(&pipe);
    assert_eq!((got.frames, got.target, ledger.output_waits()), (10, Some(11), 0), "merged in its target step");
    assert_eq!((rec.first_late(), ledger.lateness()), (None, (0, 0)));
    // frame 3 as usual: frame 2 flipped, a free buffer for frame 3
    assert!(panel.queue(b2));
    assert!(panel.charge(Filler::Helper(u64::MAX)).is_some());
    panel.close();
}

// Break it catches (review of #952: the set held for the output without a bound): while every scan-out buffer stays in
// use (a helper frame whose collect failed keeps its buffer until the helper is reaped) the merge held whole batches
// for ever, the set for the screen collecting each one's record without a bound, the used counts, the statistics and
// the accounting stopped with the picture.
#[test]
fn a_set_held_for_the_output_is_bounded() {
    let (pipe, c, steps) = timed_pipe();
    let ledger = pipe.pool.ledger().clone();
    ledger.widen(Owner::Presentation, 3);
    let held: Vec<_> = (0..3).map(|_| ledger.charge(Owner::Presentation).expect("a free buffer")).collect();
    let mut helper = Helper::default();
    let mut step = 11;
    let mut batch = |step: u64| {
        let (_, fed) = admit_and_feed(&pipe, c, 5);
        while pipe.help(&mut helper) {}
        drop(fed);
        // its buffer back with the board for the next read
        assert!(pipe.take_buffer().is_some());
        steps.publish(Snapshot { step, next_ns: (101 + 33 * (step - 10)) * MS, period_ns: 33_333_333 });
    };
    for k in 1..=OUTPUT_HOLD as u64 {
        batch(step);
        step += 1;
        assert_eq!((merge_once(&pipe).frames, ledger.output_waits()), (0, k), "held, step {}", k);
        let waiting = Mail::lock(&pipe.mail).full.as_ref().map(|a| (a.batches, a.records.len()));
        assert_eq!(waiting, Some((k as usize, k as usize)), "the batches waiting for the output, step {}", k);
    }
    // past the bound the merge goes on while the output still holds what it shows: every batch once, each accounted
    batch(step);
    let got = merge_once(&pipe);
    assert_eq!((got.frames, ledger.output_waits()), (5 * (OUTPUT_HOLD as u64 + 1), OUTPUT_HOLD as u64));
    assert!(Mail::lock(&pipe.mail).full.is_none(), "none waiting");
    assert_eq!(ledger.lateness().0, OUTPUT_HOLD as u64, "all but the last late");
    // the output still full: no hold again until a buffer was free
    batch(step + 1);
    assert_eq!((merge_once(&pipe).frames, ledger.output_waits()), (5, OUTPUT_HOLD as u64));
    held.into_iter().for_each(Charge::release);
    batch(step + 2);
    assert_eq!((merge_once(&pipe).frames, ledger.output_waits()), (5, OUTPUT_HOLD as u64), "a buffer free");
}

// Break it catches (review of #952: the publication's fold cost grew with the set it folds into): a set for the screen
// that collected many batches copied its records and the statistics of their newest records into each publication's
// own set, so each batch published while the screen held cost more than the one before.
#[test]
fn a_publication_moves_the_records_of_the_set_it_folds_into() {
    let (pipe, c, _) = timed_pipe();
    let ledger = pipe.pool.ledger().clone();
    ledger.widen(Owner::Presentation, 1);
    let out = ledger.charge(Owner::Presentation).expect("a buffer");
    let mut helper = Helper::default();
    let mut recs = Vec::new();
    for _ in 0..6 {
        let (rec, fed) = admit_and_feed(&pipe, c, 5);
        while pipe.help(&mut helper) {}
        drop(fed);
        assert!(pipe.take_buffer().is_some());
        recs.push(rec);
    }
    // each record once in the set for the screen (one in the test's hand): moved, not copied, at every publication
    assert!(
        recs.iter().all(|r| Arc::strong_count(r) == 2),
        "{:?}",
        recs.iter().map(Arc::strong_count).collect::<Vec<_>>()
    );
    assert_eq!(Mail::lock(&pipe.mail).full.as_ref().map(|a| a.records.len()), Some(6));
    out.release();
    assert_eq!(merge_once(&pipe).frames, 30);
}

// Break it catches (review of #952, non-blocking: STOP may miss a set during publication): a whole batch whose maps a
// drawer is folding into the set for the screen when STOP comes (the set out of the mailbox meanwhile) not committed
// by the stopped step but left out by the next one, although it was whole at the STOP. The wait's bound is the test's
// own (long: a descheduled drawer does not fail it), and the drawer gives up after `GUARD` (a stopped step that no
// longer waits does not hang it).
#[test]
fn stop_commits_a_set_that_is_being_published() {
    const GUARD: std::time::Duration = std::time::Duration::from_secs(10);
    let (mut pipe, c, _) = timed_pipe();
    pipe.publish_wait = 3 * GUARD;
    let (_, fed) = admit_and_feed(&pipe, c, 10);
    let mut helper = Helper::default();
    while pipe.help(&mut helper) {}
    drop(fed);
    // a publication in progress: a drawer took the set for the screen out to fold a batch into it
    let set = {
        let mut mb = Mail::lock(&pipe.mail);
        mb.publishing += 1;
        mb.full.take().expect("the batch published")
    };
    let (pipe, returned) = (Arc::new(pipe), Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let drawer = {
        let (pipe, returned) = (pipe.clone(), returned.clone());
        std::thread::spawn(move || {
            // the drawer puts the set back once the stopped step waits for it, or gives up
            let end = Instant::now() + GUARD;
            while pipe.stop_waits.load(Ordering::Relaxed) == 0 && !returned.load(Ordering::Relaxed) {
                assert!(Instant::now() < end, "the stopped step never waited");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let mut mb = Mail::lock(&pipe.mail);
            mb.full = Some(set);
            mb.published();
        })
    };
    let got = pipe.commit_stopped(&mut [0; 4], &mut (0.0, 0.0));
    returned.store(true, Ordering::Relaxed);
    drawer.join().expect("the drawer");
    assert_eq!(got.frames, 10, "committed by the stopped step");
    assert!(pipe.stop_waits.load(Ordering::Relaxed) > 0, "it waited for the publication");
    assert!(Mail::lock(&pipe.mail).full.is_none());
}

// Break it catches (`PUBLISH_WAIT`: a drawer that panicked in a publication never ends it): a stopped step that waits
// for a publication without a bound, so the screen stops for good.
#[test]
fn a_publication_that_never_ends_stops_the_stopped_step_only_for_its_bound() {
    let (mut pipe, c, _) = timed_pipe();
    pipe.publish_wait = std::time::Duration::ZERO;
    let (_, fed) = admit_and_feed(&pipe, c, 10);
    let mut helper = Helper::default();
    while pipe.help(&mut helper) {}
    drop(fed);
    let set = {
        let mut mb = Mail::lock(&pipe.mail);
        mb.publishing += 1;
        mb.full.take().expect("the batch published")
    };
    assert_eq!(pipe.commit_stopped(&mut [0; 4], &mut (0.0, 0.0)), Merged::default(), "nothing to commit");
    assert_eq!(Mail::lock(&pipe.mail).publishing, 1, "the publication still in progress");
    Mail::lock(&pipe.mail).keep(set);
}

// Break it catches (review of #952, round two: the bound on the set for the screen depended on its caller merging): a
// caller that neither merges nor discards (a record session while RUN still publishes) let each whole batch add its
// record and newest statistics to the set without end. The set holds `HELD_BATCHES` at most; a batch beyond it is
// refused, its frames left out under `NoBuffer`, the set as it was.
#[test]
fn the_set_for_the_screen_holds_a_bounded_number_of_batches_whatever_its_caller() {
    let (pipe, c, _) = timed_pipe();
    let mut helper = Helper::default();
    let mut publish = || {
        let (_, fed) = admit_and_feed(&pipe, c, 5);
        while pipe.help(&mut helper) {}
        drop(fed);
        assert!(pipe.take_buffer().is_some());
    };
    for _ in 0..HELD_BATCHES {
        publish();
    }
    let held = |pipe: &Pipe| Mail::lock(&pipe.mail).full.as_ref().map(|a| (a.batches, a.records.len(), a.frames));
    let no_buffer = || c.by_cause().0[Cause::NoBuffer as usize];
    assert_eq!((held(&pipe), no_buffer()), (Some((HELD_BATCHES, HELD_BATCHES, 5 * HELD_BATCHES as u64)), 0));
    publish();
    assert_eq!(held(&pipe), Some((HELD_BATCHES, HELD_BATCHES, 5 * HELD_BATCHES as u64)), "refused, the set as it was");
    assert_eq!(no_buffer(), 5, "its frames left out, counted");
    assert_eq!(merge_once(&pipe).frames, 5 * HELD_BATCHES as u64);
    publish();
    assert_eq!(held(&pipe), Some((1, 1, 5)), "room again once merged");
}

// Break it catches: the first batch of a run (its first record number 0) or a settings stamp of 0 reported as 1, a
// zero identity taken for one not delivered yet, or a later delivery overwriting the first.
#[test]
fn a_record_keeps_a_zero_identity() {
    let steps: &'static Steps = Box::leak(Box::new(Steps::new()));
    let r = Record::new((1, 10, 0), Some(11), [0; 5], steps);
    assert_eq!(r.identity(), None, "not delivered yet");
    r.delivered(0, 0);
    assert_eq!(r.identity(), Some((0, 0)));
    r.delivered(5, 6);
    assert_eq!(r.identity(), Some((0, 0)), "delivered once");
}

// Break it catches (draw-pipeline plan, step 3b, `late_batch_keeps_target`, the part before the barrier): a batch whose
// drawing is withheld across steps losing its identity or its target, its successor admitted as if it were drawn, its
// late publication not named after the stage that was late, or published or counted twice.
#[test]
fn late_batch_keeps_target() {
    let (pipe, c, steps) = timed_pipe();
    let ledger = pipe.pool.ledger().clone();
    let source = Some(crate::board::pipe::Source { record_ns: 0, fill_ns: 0 });
    let ask = crate::board::pipe::Ask { source, ..ask(50, 3, false) };
    let (_, r) = Pipe::admit(&pipe, ask).expect("admitted");
    let rec = r.record().cloned().expect("a record");
    let frozen = (rec.id, rec.step, rec.gen, rec.target, rec.deadline);
    assert_eq!((rec.step, rec.target, rec.deadline[2]), (10, Some(11), 101 * MS), "the draw due at step 11's start");
    // the board reads it (source) and feeds it (intake), both in time; nobody draws it yet
    let mut board = crate::board::pipe::Reservation::new(Box::new(r));
    steps.set_now(100_200_000);
    board.read();
    let r = board.into_any().and_then(|r| r.downcast::<ledger::Reservation>().ok()).map(|r| *r);
    let decode: DecodeInto = Arc::new(|_: &[u8], f: &mut Frame| f.dt = 1.0);
    c.acquire(10);
    steps.set_now(100_400_000);
    let fed = pipe.feed_reserved(Box::new(Raw(10)), (1, 0, 10, 7, 41), None, decode, None, r).expect("funded");
    assert_eq!((rec.identity(), rec.completed(Stage::Draw)), (Some((41, 7)), None));
    // two steps pass with its drawing withheld: the successor is admitted less what is still to draw, the record stays
    steps.set_now(168 * MS);
    steps.publish(Snapshot { step: 12, next_ns: 201 * MS, period_ns: 33_333_333 });
    assert_eq!(Pipe::admit(&pipe, ask).map(|(n, _)| n), Some(40), "50 less the 10 not drawn");
    assert_eq!((rec.id, rec.step, rec.gen, rec.target, rec.deadline), frozen);
    // drawn now, merged in step 12: one step late, the drawing named
    let mut helper = Helper::default();
    while pipe.help(&mut helper) {}
    drop(fed);
    assert_eq!(rec.completed(Stage::Draw), Some(168 * MS));
    let mut ph = crate::wave::Phosphor::new(970, 448);
    let mut merge = || pipe.merge(&mut ph, None, &mut crate::wave::Renew::Keep, &mut [0; 4], &mut (0.0, 0.0));
    assert_eq!((merge().frames, rec.first_late()), (10, Some(Stage::Draw)));
    assert_eq!(merge(), Merged::default(), "published once");
    assert_eq!((ledger.lateness(), ledger.late_by()), ((1, 1), [0, 0, 1, 0, 0]));
}

// Break it catches: a target guessed while the view's cost is not measured (the draw time unknown), or none taken from
// an unpublished step clock while the admission itself is refused for it (3b-1's admission must stay as it was).
#[test]
fn without_a_cost_or_a_step_clock_the_admission_has_no_target() {
    let (pipe, _) = pipe();
    let (n, r) = Pipe::admit(&pipe, ask(1000, 3, false)).expect("admitted");
    assert_eq!((n, r.steps()), (5, (0, None)), "the global clock in a test is not published, no cost either");
    let (pipe, _, steps) = timed_pipe();
    steps.publish(Snapshot { step: 4, next_ns: 0, period_ns: 33_333_333 });
    assert_eq!(Pipe::admit(&pipe, ask(10, 3, false)).map(|(n, r)| (n, r.steps())), Some((10, (4, None))));
    // the board without a plan of its source (a fresh arm before any batch of its settings was read)
    steps.publish(Snapshot { step: 4, next_ns: 101 * MS, period_ns: 33_333_333 });
    let ask = crate::board::pipe::Ask { source: None, ..ask(10, 3, false) };
    assert_eq!(Pipe::admit(&pipe, ask).map(|(n, r)| (n, r.steps())), Some((10, (4, None))));
}

// Break it catches (review of #921): an admission that waits for the frame loop's write of the step clock (preempted
// in its middle by the acquisition thread, it would not finish while the reader spins), one whose grant changes when
// the snapshot is not there, or a target from a snapshot read in parts.
#[test]
fn a_write_of_the_step_clock_in_the_way_keeps_the_grant_without_a_target() {
    let (pipe, _, steps) = timed_pipe();
    let admit = || Pipe::admit(&pipe, ask(5000, 3, false)).map(|(n, r)| (n, r.steps()));
    let free = admit();
    assert_eq!(free, Some((3333, (10, Some(12)))), "a step's work at 10 us a record: past the next start, S+2");
    steps.stall(true);
    assert_eq!(admit(), Some((3333, (0, None))), "the same grant, from the period published last; no target");
    steps.stall(false);
    assert_eq!(admit(), free);
}

// Break it catches (review of #921): the board's source time taken for the records it planned, not the ones granted:
// 500 records of 50 us planned (25 ms, the fill) put a grant of five (0.25 ms) two steps on instead of one; and
// the ceiling and the target from two reads of the period.
#[test]
fn the_source_time_is_for_the_records_granted() {
    let (pipe, c, steps) = timed_pipe();
    let gen = lock(&pipe.view).gen;
    let cost = |ns| {
        *lock(&pipe.cost) = Cost::default();
        lock(&pipe.cost).note((gen, None, 0), 1, ns);
    };
    cost(1);
    let source = crate::board::pipe::Source { record_ns: 50_000, fill_ns: 25 * MS };
    assert_eq!((source.ns(500), source.ns(5), source.ns(1)), (25_000_000, 250_000, 50_000));
    // 495 records still to draw: a fresh batch is granted the legal minimum, five
    let held = feed(&pipe, c, 495, None).expect("room");
    let ask = crate::board::pipe::Ask { source: Some(source), ..ask(500, 3, false) };
    let (n, r) = Pipe::admit(&pipe, ask).expect("admitted");
    assert_eq!((n, r.steps()), (5, (10, Some(11))), "0.25 ms of source and 500 ns of drawing: S+1");
    // the period of the snapshot, not another read: a step of 1 us at 10 ns a record grants 100
    drop((r, held));
    cost(10);
    steps.publish(Snapshot { step: 10, next_ns: 101 * MS, period_ns: 1000 });
    assert_eq!(Pipe::admit(&pipe, ask).map(|(n, _)| n), Some(100));
}

/// `pipe()` showing the software Average.
fn average_pipe() -> (Pipe, &'static Counters) {
    let (pipe, c) = pipe();
    pipe.set_view(Some(&Model { acq: AcqMode::Average, ..Default::default() }), 970, 448);
    (pipe, c)
}

// Break it catches (draw-pipeline plan, step 3b, `whole_path_fits`: withhold a charge, zero arms): an admission funded
// while the readers hold every buffer, the queue to the screen every retained place, or the screen every Contribution
// place the software Average's runs need; one that keeps a charge of another owner when it is refused; or one refused
// for a full output (the output holds its picture, ADR 0098: the presentation does not hold the source).
#[test]
fn a_withheld_charge_of_each_owner_admits_nothing() {
    for owner in [Owner::Samples, Owner::Retained, Owner::Contribution] {
        let (pipe, _) = if owner == Owner::Contribution { average_pipe() } else { pipe() };
        let ledger = pipe.pool.ledger().clone();
        let full: Vec<Charge> = (0..ledger.bound(owner)).map(|_| ledger.charge(owner).expect("room")).collect();
        let before = Owner::ALL.map(|o| ledger.charged(o));
        let refused = ledger.refused(owner);
        assert!(Workers::admit(&pipe, ask(300, 3, false)).is_none(), "{:?} at its bound", owner);
        // counted for the owner that is full, also when the admission declines before it tries a charge
        assert_eq!(ledger.refused(owner), refused + 1, "{:?}: the refusal counted for it", owner);
        assert_eq!(Owner::ALL.map(|o| ledger.charged(o)), before, "{:?}: nothing kept when refused", owner);
        assert_eq!((ledger.decision(), ledger.admissions()), ((300, 0), (0, 0)));
        // one place back: admitted, and funded with each owner's charge
        let mut full = full;
        full.pop().expect("one").release();
        let (n, r) = Workers::admit(&pipe, ask(300, 3, false)).expect("a place is back");
        let held = |o| 1 + (owner == o) as usize * full.len();
        let charged = Owner::ALL.map(|o| ledger.charged(o));
        assert_eq!(charged[..3], [0, held(Owner::Samples), held(Owner::Retained)], "{:?}", owner);
        if owner == Owner::Contribution {
            assert_eq!((n, charged[3]), (5, ledger.bound(owner)), "the Average: one run, the room the screen left");
        }
        drop(r);
        full.into_iter().for_each(Charge::release);
        assert_eq!(Owner::ALL.map(|o| ledger.charged(o)), [0; 5], "{:?}: every charge back", owner);
    }
    // a full output refuses nothing: the screen holds its picture, the source goes on within its own bounds
    let (pipe, _) = pipe();
    let ledger = pipe.pool.ledger().clone();
    ledger.declare(Owner::Presentation, 1);
    let shown = ledger.charge(Owner::Presentation).expect("room");
    assert!(Workers::admit(&pipe, ask(300, 3, false)).is_some());
    shown.release();
}

// Break it catches (draw-pipeline plan, step 3b, `whole_path_fits`: each owner's live slots within the fixture,
// including the largest map/run mix): the Average's admissions funding more runs than the screen has room for, a batch
// longer than its runs cover, the runs not handed to its drawers (charged twice) or not given back, or the drawers'
// sets and the runs together beyond the Contribution bound across a change from the Average to maps.
#[test]
fn each_owner_stays_within_its_bound_with_the_largest_map_and_run_mix() {
    let (pipe, c) = average_pipe();
    let ledger = pipe.pool.ledger().clone();
    let bound = |o| ledger.bound(o);
    // admissions until the Contribution room is spent: every one funded with its runs, never beyond the bound
    let mut held = Vec::new();
    while let Some((n, mut r)) = Pipe::admit(&pipe, Ask { pool: 100, ..ask(1000, 3, false) }) {
        assert!(r.fund() && n as usize <= 1000);
        assert!(ledger.charged(Owner::Contribution) <= bound(Owner::Contribution));
        held.push((n, r));
    }
    let runs: usize = held.iter().map(|(n, _)| (*n as usize).div_ceil(AVG_CLAIM)).sum();
    assert_eq!((ledger.charged(Owner::Contribution), runs), (bound(Owner::Contribution), bound(Owner::Contribution)));
    assert!(ledger.charged(Owner::Retained) <= bound(Owner::Retained) && ledger.charged(Owner::Samples) <= 99);
    // a batch fed hands its runs to its drawers: the same charges, not new ones; unused they go back with it
    let (n, r) = held.pop().expect("one");
    c.acquire(n.min(1024) as u64);
    let b = feed(&pipe, c, (n as usize).min(1024), Some(r)).expect("funded");
    assert_eq!(lock(&b.runs).len(), (n as usize).div_ceil(AVG_CLAIM));
    assert_eq!(ledger.charged(Owner::Contribution), bound(Owner::Contribution));
    drop(b);
    // its unused runs went back with it: admitted again until the room is spent, as the screen takes none
    while let Some(admitted) = Pipe::admit(&pipe, Ask { pool: 100, ..ask(1000, 3, false) }) {
        held.push(admitted);
    }
    assert_eq!(ledger.charged(Owner::Contribution), bound(Owner::Contribution));
    // the view changes to maps while the runs funded still hold the room: the drawers' sets meet the one bound, their
    // records are left out for want of a set (counted), never drawn beyond it
    pipe.set_view(Some(&Model::default()), 970, 448);
    let mut helper = Helper::default();
    // records without samples, one a second apart: drawn as sparse records, nothing in the picture
    let decode: DecodeInto = Arc::new(|_: &[u8], f: &mut Frame| f.dt = 1.0);
    let mut maps = |what| {
        c.acquire(64);
        let b = pipe.feed_reserved(Box::new(Raw(64)), (1, 0, 64, 0, 0), None, decode.clone(), None, None);
        while pipe.help(&mut helper) {
            assert!(ledger.charged(Owner::Contribution) <= bound(Owner::Contribution), "{}", what);
        }
        drop(b);
    };
    let excluded = c.by_cause().0[Cause::NoBuffer as usize];
    maps("runs and sets");
    assert_eq!(c.by_cause().0[Cause::NoBuffer as usize] - excluded, 64, "no set beyond the bound");
    // the runs given back: the sets have their room
    held.clear();
    maps("sets");
    assert_eq!(c.by_cause().0[Cause::NoBuffer as usize] - excluded, 64);
    assert!(
        ledger.charged(Owner::Contribution) > 0 && ledger.charged(Owner::Contribution) <= bound(Owner::Contribution)
    );
    pipe.discard(true, true);
    assert_eq!((ledger.charged(Owner::Samples), ledger.charged(Owner::Retained), ledger.failed()), (0, 0, 0));
}

// Break it catches (review of #927, the production path of a funded software Average): the drawers (`work`) not taking
// the `Contribution` charges the batch's admission funded (`Batch::runs`) and charging each run again: at a bound equal
// to the runs funded every run is refused and its records left out for want of a place (NoBuffer), where each should
// fold on a funded charge; or the runs a short delivery leaves unused kept charged after the batch goes, or the runs'
// charges kept once the screen takes them (`take_average`).
#[test]
fn a_funded_average_batch_folds_every_run_on_the_charges_its_admission_funded() {
    let n = 3 * AVG_CLAIM;
    for (delivered, what) in [(n, "full delivery"), (AVG_CLAIM + 1, "short delivery")] {
        let (pipe, c) = average_pipe();
        let ledger = pipe.pool.ledger().clone();
        // the screen's room: exactly the three runs the admission funds
        ledger.declare(Owner::Contribution, 3);
        let (granted, r) = Pipe::admit(&pipe, Ask { floor: n as u32, ..ask(n as u32, 3, false) }).expect("room");
        assert_eq!((granted as usize, ledger.charged(Owner::Contribution)), (n, 3), "{}: three runs funded", what);
        let refused = ledger.refused(Owner::Contribution);
        c.acquire(delivered as u64);
        let decode: DecodeInto = Arc::new(|_: &[u8], f: &mut Frame| f.dt = 1.0);
        let b = pipe.feed_reserved(Box::new(Raw(delivered)), (1, 0, delivered, 0, 0), None, decode, None, Some(r));
        // a worker (`work`, on this thread) folds the batch; the batch goes with it
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        tx.send(b.expect("funded")).expect("the worker's queue");
        drop(tx);
        work(rx, &pipe.view, &pipe.mail, &pipe.cost);
        let runs = delivered.div_ceil(AVG_CLAIM);
        assert_eq!(Mail::lock(&pipe.mail).avg.len(), runs, "{}: every run folded", what);
        assert_eq!(ledger.charged(Owner::Contribution), runs, "{}: one funded charge a run, the unused back", what);
        let no_buffer = c.by_cause().0[Cause::NoBuffer as usize];
        assert_eq!((ledger.refused(Owner::Contribution), no_buffer), (refused, 0), "{}: nothing refused", what);
        // the screen takes the runs: every record folded, every charge back
        assert_eq!(pipe.take_average().iter().map(|r| r.frames).sum::<usize>(), delivered, "{}", what);
        assert_eq!((ledger.charged(Owner::Contribution), ledger.failed()), (0, 0), "{}: released", what);
    }
}
