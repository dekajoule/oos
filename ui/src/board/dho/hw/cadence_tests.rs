// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The cadence model of #998: batches against screen steps on one virtual clock, with the board's real fill plan
//! (`plan::planned_fill`, `plan::ReadCost`) and the workers' real aim (`ledger::target`, `Ledger::step_for`), and the
//! main before it as the reference that shows the beat. No threads, no wall clock (ADR 0020).
//!
//! The view of the unit measurements: one channel, 5 us/div, 70k points, a trigger every 1.02 ms (the 100 kHz square
//! in Auto gave some 980 records a second), 32.5 steps a second. A batch: the arm (0.1 ms) right after the read and
//! intake of the one before (arming ahead), its records from the arm on, its fill, its read (0.3 ms and 20 us a
//! record), its intake (0.5 ms), then the drawing of its records (three workers, 0.3 ms a record) up to its
//! publication; so a batch of the 25 ms fill takes some 26 ms, as the unit's 39.3 reads a second at 32.2 steps (#998).
//! A merge at each step's start shows the batches published since the merge before (minimum persistence, the 3c
//! barrier); a step with none keeps its picture. Scatter from a fixed sequence: the read +-0.1 ms, the intake +-0.2
//! ms, the drawing +-1 ms, the backlog the workers' lead is worked back from 0 to 9 records.

use super::plan;
use crate::drawpipe::ledger::{self, Ledger};
use crate::pacing::Snapshot;

const PERIOD_US: u64 = 30_770;
const TRIGGER_US: u64 = 1_020;
const GRANT: u64 = 57;
const COST_US: u64 = 300;
const WORKERS: u64 = 3;
const INTAKE_US: u64 = 500;
const ARM_US: u64 = 100;
const STEPS: u64 = 340;
const WARM: u64 = 20;

/// What a run gave: records of each new picture, reads, steps, batches published after their target, merges of two
/// batches or more, steps that kept their picture.
#[derive(Debug, Default)]
struct Model {
    pictures: Vec<u64>,
    reads: u64,
    late: u64,
    doubled: u64,
    kept: u64,
}

impl Model {
    fn mean(&self) -> f64 {
        self.pictures.iter().sum::<u64>() as f64 / self.pictures.len() as f64
    }
    /// relative standard deviation of the records of a picture
    fn spread(&self) -> f64 {
        let m = self.mean();
        let var = self.pictures.iter().map(|&n| (n as f64 - m).powi(2)).sum::<f64>() / self.pictures.len() as f64;
        var.sqrt() / m
    }
    /// the smallest picture against the median
    fn least(&self) -> f64 {
        let mut v = self.pictures.clone();
        v.sort_unstable();
        v[0] as f64 / v[v.len() / 2] as f64
    }
}

/// A fixed sequence in -1..1 (a linear congruential generator).
struct Scatter(u64);

impl Scatter {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }
    fn us(&mut self, around: u64, by: u64) -> u64 {
        (around as f64 + self.next() * by as f64).max(0.0) as u64
    }
}

/// One run from the trigger phase `phase_us`, `locked` with this change's fill and aim, else as main was before it:
/// the fill planned when the acquisition is called, up to 25 ms after the first record, ended early where the source's
/// deadline is sooner, never held; the target from the source plan with the 25 ms fill, several batches a step.
fn run(phase_us: u64, locked: bool) -> Model {
    let p = oos_hal::dho::hz::prep(1, oos_hal::dho::seq::tdiv_fs(5e-6), 0, 0);
    let record_us = plan::record_ns(&p) / 1000;
    let (ledger, mut read_cost, mut s) = (Ledger::new(), plan::ReadCost::default(), Scatter(phase_us + 1));
    let start = |k: u64| k * PERIOD_US;
    let snap = |now: u64| Snapshot {
        step: now / PERIOD_US,
        next_ns: start(now / PERIOD_US + 1) * 1000,
        period_ns: PERIOD_US * 1000,
    };
    // (publication, records, target) of every batch
    let mut batches = Vec::new();
    let mut armed_at = PERIOD_US;
    while armed_at < start(STEPS + 2) {
        // the admission, at the arm: the workers' lead over the grant and a scattered backlog, their target
        let lead_us = (GRANT + s.us(5, 4)) * COST_US / WORKERS;
        let read_planned = read_cost.planned_us(1);
        let (target, lead_us) = if locked {
            let pre = (record_us + read_planned + lead_us) * 1000;
            let t = ledger::target(snap(armed_at), armed_at * 1000, pre).expect("a step clock");
            let (t, lead) = ledger.step_for(t, lead_us * 1000);
            (t, lead / 1000)
        } else {
            let pre = (record_us + (GRANT - 1) * record_us).min(record_us + 25_000) + lead_us;
            (ledger::target(snap(armed_at), armed_at * 1000, pre * 1000).expect("a step clock"), lead_us)
        };
        let due = start(target).saturating_sub(lead_us);
        let call = armed_at + ARM_US;
        // the first record after the arm
        let first = (call.saturating_sub(phase_us)).div_ceil(TRIGGER_US) * TRIGGER_US + phase_us + record_us;
        let fill = if locked {
            plan::planned_fill(&p, Some(due), first, read_planned)
        } else {
            let wait = (25_000u64).min(due.saturating_sub(call).saturating_sub(record_us));
            oos_hal::dho::seq::Fill { wait_us: wait, hold: false }
        };
        let full = first + (GRANT - 1) * TRIGGER_US;
        let end = if fill.hold { first + fill.wait_us } else { (first + fill.wait_us).min(full) };
        let records = ((end.min(full) - first) / TRIGGER_US + 1).min(GRANT);
        let read = s.us(300 + 20 * records, 100);
        read_cost.took(1, read);
        let intake = s.us(INTAKE_US, 200);
        let published = end + read + intake + s.us(records * COST_US / WORKERS, 1_000);
        batches.push((published, records, target));
        armed_at = end + read + intake;
    }
    let mut m = Model::default();
    let mut shown = 0;
    for k in 1..STEPS {
        let new: Vec<_> = batches[shown..].iter().take_while(|b| b.0 <= start(k)).copied().collect();
        shown += new.len();
        if k < WARM {
            continue;
        }
        m.reads += new.len() as u64;
        m.late += new.iter().filter(|b| k > b.2).count() as u64;
        m.doubled += (new.len() > 1) as u64;
        match new.iter().map(|b| b.1).sum::<u64>() {
            0 => m.kept += 1,
            n => m.pictures.push(n),
        }
    }
    m
}

// Break it catches (#998): batches not locked to the steps (a fill planned before the first record, ended when the
// ring is full or capped at 25 ms below its slot), which the 3c merge shows as pictures of 0, 1 or 2 batches of uneven
// size; or the read left out of the fill's plan, which made the batches late. Two batches aimed at one step, which the
// held fill alone rarely produces, are `each_step_is_meant_for_one_batch_and_the_lead_is_smoothed`.
// The model of main before this change shows the beat it replaces (the unit: records a picture with an SD of 25 %).
// Locked: 320 reads in 320 steps, 28.7 records a picture with an SD of 1.6 % (the trigger's quantization), the least
// 97 % of the median, none late, doubled or kept, at every phase of the trigger against the steps.
#[test]
fn the_locked_cadence_gives_each_step_one_batch_of_even_records() {
    let steps = (STEPS - WARM) as f64;
    for phase_us in (0..TRIGGER_US).step_by(85) {
        let m = run(phase_us, true);
        let what = format!("phase {} us: {:?}", phase_us, (m.mean(), m.spread(), m.least(), m.reads, m.late));
        assert!((m.reads as f64 / steps - 1.0).abs() <= 0.01, "one read a step, {}", what);
        assert!(m.spread() <= 0.03 && m.least() >= 0.9, "even records a picture, {}", what);
        assert!(m.late as f64 <= 0.01 * steps && m.doubled == 0 && m.kept == 0, "late, doubled or kept, {}", what);
        assert!(m.mean() >= 20.0, "most of a step's records, {}", what);
        // main before: some 1.6 reads a step, every other picture of two batches, the records' spread above 10 %
        let before = run(phase_us, false);
        let beat = before.reads as f64 / steps > 1.3 && before.doubled as f64 > 0.4 * steps;
        assert!(beat && before.spread() > 3.0 * m.spread(), "the beat before, phase {}: {:?}", phase_us, before);
    }
}
