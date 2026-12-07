// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The record of one admitted batch (draw-pipeline plan, step 3b: reservation and delivery, the proposed readings):
//! its identity and the screen step it is meant for, frozen at admission; the latest completion of each stage, worked
//! back from that step; and when each stage did complete, written once by the stage's owner. At publication the first
//! stage past its deadline, in dependency order, names why a late batch was late.
//!
//! One record per admission, shared by the reservation, the batch and the drawers' maps (`Arc`): no clock and no
//! allocation per frame. Its size is checked at compile time against the plan's 176 bytes.

use crate::pacing::{Snapshot, Steps};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};

/// The stages of a batch's path, in dependency order: a tie goes to the earlier one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// recorded and read by the board (`board::pipe::Reservation::read`)
    Source,
    /// handed to the drawers (`Pipe::feed_reserved`)
    Intake,
    /// the last frame drawn: the drawers let its buffer go
    Draw,
    /// merged into the screen's picture
    Merge,
    /// shown: written by the output's owner (not owned yet: draw-pipeline plan, step 3b, presentation owner)
    Output,
}

impl Stage {
    pub const ALL: [Stage; 5] = [Stage::Source, Stage::Intake, Stage::Draw, Stage::Merge, Stage::Output];
}

/// The publication (`Record::outcome`): not yet, or on time; else the index of the first stage late.
const UNPUBLISHED: u8 = u8::MAX;
const ON_TIME: u8 = u8::MAX - 1;

/// The delivery (`Record::delivery`): not yet, being written by the one delivery that won it, or written.
const UNDELIVERED: u8 = 0;
const DELIVERING: u8 = 1;
const DELIVERED: u8 = 2;

/// One admitted batch. Frozen at admission: its number, the step it was admitted in, the mapping generation it was
/// admitted under, the step it is meant for and the deadline of each stage (ns on the step clock, 0: none). Written
/// once at delivery: the number of its first record and the board's settings stamp, zero included (`delivery` says
/// whether they are written). Written once each: the completion of each stage (0: not yet) and the publication, on
/// time or with the first stage late (`outcome`): a batch merged by more than one merge before the barrier is
/// accounted at its first only.
pub struct Record {
    pub id: u64,
    pub step: u64,
    pub gen: u64,
    pub target: Option<u64>,
    pub deadline: [u64; Stage::ALL.len()],
    seq0: AtomicU64,
    stamp: AtomicU64,
    done: [AtomicU64; Stage::ALL.len()],
    delivery: AtomicU8,
    outcome: AtomicU8,
    clock: &'static Steps,
}

// the plan's budget for a batch's record: at most 176 bytes inline, padding included
const _: () = assert!(std::mem::size_of::<Record>() <= 176);

impl Record {
    pub fn new(
        (id, step, gen): (u64, u64, u64),
        target: Option<u64>,
        deadline: [u64; Stage::ALL.len()],
        clock: &'static Steps,
    ) -> Record {
        Record {
            id,
            step,
            gen,
            target,
            deadline,
            seq0: AtomicU64::new(0),
            stamp: AtomicU64::new(0),
            done: Default::default(),
            delivery: AtomicU8::new(UNDELIVERED),
            outcome: AtomicU8::new(UNPUBLISHED),
            clock,
        }
    }

    /// The latest completion of each stage for a batch meant for step `target` of the clock `at`, whose drawing needs
    /// `draw_ns` (what is before it and its own records): all work before the merge by the target's start, the draw's
    /// deadline; the source and the intake `draw_ns` earlier (the intake's own service is not planned yet: the stage
    /// clocks measure it); the merge and the output by the target's end (their service joins when the output is owned).
    pub fn deadlines(at: Snapshot, target: u64, draw_ns: u64) -> [u64; Stage::ALL.len()] {
        let start = at.next_ns + target.saturating_sub(at.step + 1) * at.period_ns;
        let (before, end) = (start.saturating_sub(draw_ns), start + at.period_ns);
        [before, before, start, end, end]
    }

    /// Delivered: the number of its first record and the board's settings stamp (identity, once; both may be zero).
    pub fn delivered(&self, seq0: u64, stamp: u64) {
        if self.delivery.compare_exchange(UNDELIVERED, DELIVERING, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            self.seq0.store(seq0, Ordering::Relaxed);
            self.stamp.store(stamp, Ordering::Relaxed);
            self.delivery.store(DELIVERED, Ordering::Release);
        }
    }

    /// The number of its first record and the settings stamp, as delivered (None: not yet).
    #[cfg(test)]
    pub fn identity(&self) -> Option<(u64, u64)> {
        (self.delivery.load(Ordering::Acquire) == DELIVERED)
            .then(|| (self.seq0.load(Ordering::Relaxed), self.stamp.load(Ordering::Relaxed)))
    }

    /// `stage` complete now: the first completion stays.
    pub fn done(&self, stage: Stage) {
        let now = self.clock.now_ns().max(1);
        let _ = self.done[stage as usize].compare_exchange(0, now, Ordering::AcqRel, Ordering::Relaxed);
    }

    /// When `stage` completed (None: not yet).
    pub fn completed(&self, stage: Stage) -> Option<u64> {
        Some(self.done[stage as usize].load(Ordering::Acquire)).filter(|&t| t > 0)
    }

    /// The first stage, in dependency order, past its deadline at `now`: completed after it, or, before the merge, not
    /// completed while its deadline has passed (a drawer hands its part of a batch on before the last share of the
    /// batch is drawn: the drawing is late though nobody stamped it yet).
    fn late_stage(&self, now: u64) -> Option<Stage> {
        Stage::ALL.into_iter().find(|&s| {
            let due = self.deadline[s as usize];
            due > 0 && self.completed(s).map_or((s as usize) < Stage::Merge as usize && now > due, |t| t > due)
        })
    }

    /// Whether it was published (merged) already, on time or late.
    pub fn accounted(&self) -> bool {
        self.outcome.load(Ordering::Acquire) != UNPUBLISHED
    }

    /// Published (merged) in screen step `step`: the merge stamped. Only its first publication counts, on time or
    /// not: when that is after its target, the steps it slipped and the first stage late (the merge itself when no
    /// stage before it shows the delay; a stage before the merge not complete yet counts once its deadline is past),
    /// kept; a later publication of the same batch (None) accounts nothing.
    pub fn published(&self, step: u64) -> Option<(u64, Stage)> {
        let now = self.clock.now_ns();
        self.done(Stage::Merge);
        let late = self.target.and_then(|t| step.checked_sub(t)).filter(|&n| n > 0);
        let late = late.map(|slip| (slip, self.late_stage(now).unwrap_or(Stage::Merge)));
        let outcome = late.map_or(ON_TIME, |(_, first)| first as u8);
        self.outcome.compare_exchange(UNPUBLISHED, outcome, Ordering::AcqRel, Ordering::Relaxed).ok()?;
        late
    }

    /// The first stage late, once it was published late.
    #[cfg(test)]
    pub fn first_late(&self) -> Option<Stage> {
        Stage::ALL.get(self.outcome.load(Ordering::Acquire) as usize).copied()
    }
}
