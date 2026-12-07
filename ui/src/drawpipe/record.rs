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

/// Not sealed yet (`Record::seal`).
const UNSEALED: u64 = u64::MAX;

/// No stage was late (`Record::first_late`).
const NONE: u8 = u8::MAX;

/// One admitted batch. Frozen at admission: its number, the step it was admitted in, the mapping generation it was
/// admitted under, the step it is meant for and the deadline of each stage (ns on the step clock, 0: none). Written
/// once at delivery: the number of its first record and the board's settings stamp, and the seal: the records it was
/// granted and the M that were read, its members the first M (`sealed`). Written once each: the completion
/// of each stage (0: not yet) and, at a late publication, the first stage late.
pub struct Record {
    pub id: u64,
    pub step: u64,
    pub gen: u64,
    pub target: Option<u64>,
    pub deadline: [u64; Stage::ALL.len()],
    seq0: AtomicU64,
    stamp: AtomicU64,
    /// granted << 32 | delivered, `UNSEALED` before the delivery
    seal: AtomicU64,
    done: [AtomicU64; Stage::ALL.len()],
    first_late: AtomicU8,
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
            seal: AtomicU64::new(UNSEALED),
            done: Default::default(),
            first_late: AtomicU8::new(NONE),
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

    /// Delivered: the number of its first record and the board's settings stamp (identity, once).
    pub fn delivered(&self, seq0: u64, stamp: u64) {
        let _ = self.seq0.compare_exchange(0, seq0.max(1), Ordering::AcqRel, Ordering::Relaxed);
        let _ = self.stamp.compare_exchange(0, stamp.max(1), Ordering::AcqRel, Ordering::Relaxed);
    }

    /// The number of its first record and the settings stamp, as delivered (0: not yet).
    #[cfg(test)]
    pub fn identity(&self) -> (u64, u64) {
        (self.seq0.load(Ordering::Acquire), self.stamp.load(Ordering::Acquire))
    }

    /// Sealed at delivery (draw-pipeline plan, step 3b, reservation and delivery), once: of the `granted` records,
    /// `delivered` were read. Its members are the first `delivered` (a full batch); the places no record filled are
    /// neither acquired nor excluded.
    pub fn sealed(&self, granted: u32, delivered: u32) {
        let v = (granted as u64) << 32 | delivered.min(granted) as u64;
        let _ = self.seal.compare_exchange(UNSEALED, v, Ordering::AcqRel, Ordering::Relaxed);
    }

    /// Its members, once sealed: the records 0..M of its delivery, of the granted places (None: not sealed yet).
    #[cfg(test)]
    pub fn members(&self) -> Option<(std::ops::Range<u32>, u32)> {
        let v = Some(self.seal.load(Ordering::Acquire)).filter(|&v| v != UNSEALED)?;
        Some((0..v as u32, (v >> 32) as u32))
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

    /// The first stage, in dependency order, that completed after its deadline.
    fn late_stage(&self) -> Option<Stage> {
        Stage::ALL.into_iter().find(|&s| {
            self.completed(s).is_some_and(|t| self.deadline[s as usize] > 0 && t > self.deadline[s as usize])
        })
    }

    /// Published (merged) in screen step `step`: the merge stamped; when that is after its target, the steps it
    /// slipped and the first stage late (the merge itself when no stage before it shows the delay), kept once.
    pub fn published(&self, step: u64) -> Option<(u64, Stage)> {
        self.done(Stage::Merge);
        let slip = self.target.and_then(|t| step.checked_sub(t)).filter(|&n| n > 0)?;
        let first = self.late_stage().unwrap_or(Stage::Merge);
        let _ = self.first_late.compare_exchange(NONE, first as u8, Ordering::AcqRel, Ordering::Relaxed);
        Some((slip, first))
    }

    /// The first stage late, once it was published late.
    #[cfg(test)]
    pub fn first_late(&self) -> Option<Stage> {
        Stage::ALL.get(self.first_late.load(Ordering::Acquire) as usize).copied()
    }
}
