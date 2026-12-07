// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The admission of a batch from the one ledger (draw-pipeline plan, step 3b, the first part of `whole_path_fits`):
//! the ceiling from the step period, a record's cost and the backlog, what declines, and the reservation that funds a
//! batch's buffer before its arm. Time and events are injected: periods and costs are arguments, the readers' charges
//! and the deliveries are explicit steps; no worker thread and no wall clock.

use super::ledger::{ceiling, Ledger, Owner};
use super::*;
use crate::board::pipe::Workers;

/// A read-out buffer of `frames` empty frames of one byte.
struct Raw(usize);

impl RawBatch for Raw {
    fn bytes(&self) -> &[u8] {
        &[0; 16][..self.0]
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
    assert_eq!(at(timer, None, 0), Some(1000), "nothing measured: the plan");
    assert_eq!(at(timer, None, 300), Some(700), "nothing measured: the plan less the backlog");
    // what a record costs follows the view's batches by a quarter each, a new mapping starts over
    let mut cost = Cost::default();
    cost.note(1, 8, 8 * 625_000);
    cost.note(1, 4, 4 * 1_250_000);
    assert_eq!((cost.per_frame(1), cost.per_frame(2)), (Some(781_250), None));
    cost.note(2, 2, 2 * 33_000_000);
    assert_eq!((cost.per_frame(1), cost.per_frame(2)), (None, Some(33_000_000)));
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
    assert!(w.admit(300, 5, 3, false).is_none());
    assert_eq!((ledger.decision(), ledger.refused(Owner::Samples)), ((300, 0), 1));
    w.blocked();
    assert_eq!(ledger.admissions(), (1, 0));
    // one reader done: the next batch is funded, its charge taken before the arm
    drop(held);
    let (n, r) = w.admit(300, 5, 3, false).expect("a buffer is back");
    assert_eq!((n, ledger.decision(), ledger.charged(Owner::Samples)), (300, (300, 300), 1));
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
    let (_, r) = w.admit(10, 5, 2, false).expect("room");
    assert!(w.admit(10, 5, 2, false).is_none(), "the readers' one buffer is reserved");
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

// Break it catches: the host case of ten armed and one read (hal/tests/idle_during_ring_fill.rs,
// `without_work_the_wait_is_unchanged`) cancelling its admission or leaving records out for the nine places no
// record filled: a batch of one is not fed, its admission goes back unused, nothing is excluded.
#[test]
fn ten_armed_and_one_read_return_nine_places_unused() {
    let (pipe, c) = pipe();
    let ledger = pipe.pool.ledger().clone();
    let (n, r) = Workers::admit(&pipe, 10, 5, 3, false).expect("room");
    assert_eq!((n, ledger.charged(Owner::Samples)), (10, 1));
    // the read delivers one record: the board queues it as the newest and gives the admission back
    c.acquire(1);
    r.unused();
    Counters::leave(&c.intake, 1);
    assert_eq!((ledger.charged(Owner::Samples), ledger.admissions(), ledger.failed()), (0, (0, 0), 0));
    assert_eq!((c.by_cause().1, c.in_flight(|| 0, 0).total()), (0, 0));
}

// Break it catches: an admission that does not follow what a record costs, the records the workers have not claimed,
// or a change of view (a new mapping has no cost yet: its plan, less what is still to claim).
#[test]
fn the_admission_follows_cost_backlog_and_view() {
    let (pipe, c) = pipe();
    let ledger = pipe.pool.ledger().clone();
    let admit = |cap| Workers::admit(&pipe, cap, 5, 3, false).map(|(n, _)| n);
    assert_eq!(admit(1000), Some(1000), "nothing measured: the plan");
    let gen = lock(&pipe.view).gen;
    // workers = 0 counts as one: one record of 33.333 ms / 100 a step's hundredth
    lock(&pipe.cost).note(gen, 1, crate::pacing::period_ns() / 100);
    assert_eq!(admit(1000), Some(100));
    let b = feed(&pipe, c, 16, None).expect("room");
    assert_eq!((admit(1000), ledger.decision()), (Some(84), (1000, 84)));
    let mut m = Model::default();
    m.ch[1].on = true;
    pipe.set_view(Some(&m), 970, 448);
    assert_eq!(admit(1000), Some(984), "another view: the plan less the backlog");
    drop(b);
    assert_eq!(admit(1000), Some(1000));
    assert_eq!((ledger.charged(Owner::Samples), ledger.admissions().1), (0, 5));
}

// Break it catches: a ledger whose admissions do not reach the board's view of them (`board::pipe::Reservation`):
// one read and not fed, given back unused, counted as a cancellation.
#[test]
fn the_boards_reservation_goes_back_unused_or_cancelled() {
    let l = Ledger::new();
    l.declare(Owner::Samples, 2);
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
    lock(&pipe.cost).note(gen, 1, crate::pacing::period_ns() / 100);
    let held = feed(&pipe, c, 16, None).expect("room");
    let admit = |ahead| Workers::admit(&pipe, 1000, 5, 3, ahead);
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
