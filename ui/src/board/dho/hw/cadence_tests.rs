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
//! Two views more as the unit showed them (`AUTO`, `ON`): Dots Auto under live compression, whose read the FPGA's play
//! of every sample makes as long as its records, and Dots On, whose batch its grant bounds.

use super::plan;
use crate::drawpipe::ledger::{self, Ledger};
use crate::pacing::Snapshot;

const PERIOD_US: u64 = 30_770;
const WORKERS: u64 = 3;
const STEPS: u64 = 340;
const WARM: u64 = 20;

/// A view of the model: a record in the ring every `trigger_us` from the arm on, at most `grant` records (the board's
/// plan) and what the workers admit of them drawing at `cost_us` each (one worker), read in `read_us` and `frame_us` more a record, taken in `intake_us`, and armed
/// `arm_us` before the call after the intake of the batch before.
struct View {
    trigger_us: u64,
    grant: u64,
    cost_us: u64,
    read_us: u64,
    frame_us: u64,
    intake_us: u64,
    arm_us: u64,
}

/// The view of the author's model (the module's head).
const MODEL: View =
    View { trigger_us: 1_020, grant: 57, cost_us: 300, read_us: 300, frame_us: 20, intake_us: 500, arm_us: 100 };

/// Dots Auto at the reference view as the unit showed it with #1016 (some 110 records a batch, 16.5 batches a second,
/// the 25 ms fill): live compression (k 15, 9.4 kB a record), armed fresh each batch, the ring filling every 0.22 ms,
/// and a read the FPGA's play of every sample bounds (70 k samples at some 250 MSa/s: 0.28 ms a record), longer than a
/// step from some 105 records on.
const AUTO: View =
    View { trigger_us: 220, grant: 250, cost_us: 100, read_us: 1_000, frame_us: 280, intake_us: 2_000, arm_us: 600 };

/// Dots On at the reference view as the unit showed it: raw records (141 kB) read at some 170 MB/s (0.83 ms a record),
/// at most 28 a batch (the 4 MB read), drawn at a cost the workers admit 26 of in seven eighths of a step, armed ahead.
const ON: View =
    View { trigger_us: 220, grant: 28, cost_us: 3_050, read_us: 300, frame_us: 830, intake_us: 500, arm_us: 100 };

/// A view the workers bound (1 ch 1 us/div Dots as the unit showed it under the lock with seven eighths: some 140
/// records a step, 4,548 a second): short raw records (25 kB) coming fast, read at 0.15 ms each, at most 500 a batch.
const DRAWN: View =
    View { trigger_us: 20, grant: 500, cost_us: 577, read_us: 300, frame_us: 150, intake_us: 1_000, arm_us: 100 };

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

/// The end of the fill `fill` from the first record at `first`, records every `trigger_us`, `grant` armed: the HAL's
/// loop (`seq::acquire_batch_planned`), a look at the ring every 200 us, and the records in it then.
fn fill_end(fill: oos_hal::dho::seq::Fill, first: u64, trigger_us: u64, grant: u64) -> (u64, u64) {
    let mut now = first;
    loop {
        let count = ((now - first) / trigger_us + 1).min(grant);
        if !((count < grant || fill.hold) && now - first < fill.end_us(count as u32)) {
            return (now, count);
        }
        now += 200;
    }
}

/// One run of `v` from the trigger phase `phase_us`, `locked` with this change's fill and aim, else as main was before
/// it: the fill planned when the acquisition is called, up to 25 ms after the first record, ended early where the
/// source's deadline is sooner, never held; the target from the source plan with the 25 ms fill, several batches a step.
fn run(v: &View, phase_us: u64, locked: bool) -> Model {
    run_with(v, phase_us, locked, if locked { ledger::LOCKED_SHARE } else { ledger::STEP_SHARE }, (locked, locked))
}

/// `run` with the workers' grant (`ledger::ceiling`, nothing unclaimed: armed ahead) at the step share `share`, and
/// with `help` the acquisition thread drawing for the workers in its held fills, counted in the grant (`Ask::help_ns`:
/// the fills before) and in the drawing of the batch the fill after it helps with; with `bound` the records a batch
/// arms bounded by its read in the step (`ReadCost::frames`).
fn run_with(v: &View, phase_us: u64, locked: bool, share: (u64, u64), (help, bound): (bool, bool)) -> Model {
    let cap = v.grant as u32;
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
    let (mut armed_at, mut read_end) = (PERIOD_US, None);
    while armed_at < start(STEPS + 2) {
        // the admission, at the arm: the grant, the workers' lead over it and a scattered backlog, their target
        let help_us = if help { read_cost.ask(1, PERIOD_US).1 } else { 0 };
        let read_ns = read_cost.planned_us(1, 1) * 1000;
        let at = (share, help_us * 1000, read_ns);
        let most = if bound { read_cost.frames(1, PERIOD_US).max(5) } else { u32::MAX };
        let grant = ledger::ceiling(at, cap.min(most), 5, WORKERS as usize, PERIOD_US * 1000, cost(v), 0);
        let grant = grant.expect("a grant") as u64;
        let lead_us = (grant + s.us(5, 4)) * v.cost_us / WORKERS;
        let (target, lead_us) = if locked {
            let pre = (record_us + read_cost.planned_us(1, 1) + lead_us) * 1000;
            let t = ledger::target(snap(armed_at), armed_at * 1000, pre).expect("a step clock");
            let (t, lead) = ledger.step_for(t, lead_us * 1000);
            (t, lead / 1000)
        } else {
            let pre = (record_us + (grant - 1) * record_us).min(record_us + 25_000) + lead_us;
            (ledger::target(snap(armed_at), armed_at * 1000, pre * 1000).expect("a step clock"), lead_us)
        };
        // the board's slot: the way besides the drawing before the workers' deadline (`Reserved::source_left_ns`)
        let way_us = if locked { ledger::way_ns(PERIOD_US * 1000) / 1000 } else { 0 };
        let due = start(target).saturating_sub(lead_us + way_us);
        let call = armed_at + v.arm_us;
        // the first record after the arm
        let first = (call.saturating_sub(phase_us)).div_ceil(v.trigger_us) * v.trigger_us + phase_us + record_us;
        let fill = if locked {
            plan::planned_fill(&p, Some(due), first, read_cost.plan(1), PERIOD_US)
        } else {
            let wait = (25_000u64).min(due.saturating_sub(call).saturating_sub(record_us));
            oos_hal::dho::seq::Fill { wait_us: wait, hold: false, frame_ns: 0, least_us: 0 }
        };
        let (end, records) = fill_end(fill, first, v.trigger_us, grant);
        let read = s.us(v.read_us + v.frame_us * records, 100);
        read_cost.took(1, read, records as u32, end - first);
        read_cost.prep(read_end.map(|e: u64| first.saturating_sub(e)), (end + read).saturating_sub(due));
        read_end = Some(end + read);
        let intake = s.us(v.intake_us, 200);
        // drawn by the workers, and by this thread in the next fill
        let helps_us = if help { (end - first).min(PERIOD_US) } else { 0 };
        let draw_us = records * v.cost_us * PERIOD_US / (WORKERS * PERIOD_US + helps_us);
        let published = end + read + intake + s.us(draw_us, 1_000);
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
    for phase_us in (0..MODEL.trigger_us).step_by(85) {
        let m = run(&MODEL, phase_us, true);
        let what = format!("phase {} us: {:?}", phase_us, (m.mean(), m.spread(), m.least(), m.reads, m.late));
        assert!((m.reads as f64 / steps - 1.0).abs() <= 0.01, "one read a step, {}", what);
        assert!(m.spread() <= 0.03 && m.least() >= 0.9, "even records a picture, {}", what);
        assert!(m.late as f64 <= 0.01 * steps && m.doubled == 0 && m.kept == 0, "late, doubled or kept, {}", what);
        assert!(m.mean() >= 20.0, "most of a step's records, {}", what);
        // main before: some 1.6 reads a step, every other picture of two batches, the records' spread above 10 %
        let before = run(&MODEL, phase_us, false);
        let beat = before.reads as f64 / steps > 1.3 && before.doubled as f64 > 0.4 * steps;
        assert!(beat && before.spread() > 3.0 * m.spread(), "the beat before, phase {}: {:?}", phase_us, before);
    }
}

/// What a record of `v` costs the workers (ns).
fn cost(v: &View) -> Option<u64> {
    Some(v.cost_us * 1000)
}

/// Records a second of a run of `v` (the pictures after the warm-up).
fn records_s(m: &Model) -> f64 {
    m.pictures.iter().sum::<u64>() as f64 / ((STEPS - WARM) as f64 * PERIOD_US as f64 * 1e-6)
}

// Break it catches (#998, Dots Auto on the unit: 13.8 pictures a second of 66 to 264 records, 28 % late): a read
// planned as the last batch's, whatever the records the fill then gathers. Under live compression the read is as long
// as its records (the FPGA plays every sample) and longer than a step from some hundred: the source's plan aimed each
// batch two steps ahead, its fill, planned with the read of the batch before, gathered a different number of records,
// and their read moved the next one (in this model before the fix: 281 reads in 320 steps, 24 steps of two batches,
// 63 kept, records a picture with an SD of 40 %, the least a third of the median). With the read taken off the fill
// for each record in the ring and the source planned with one record's read: 320 reads, 54 records a picture with an
// SD under 1 %, none late, doubled or kept, 1,760 records a second against 1,850 with the fill before the lock.
#[test]
fn a_read_longer_than_a_step_keeps_one_batch_a_step() {
    let steps = (STEPS - WARM) as f64;
    for phase_us in (0..AUTO.trigger_us).step_by(40) {
        let m = run(&AUTO, phase_us, true);
        let what = format!("phase {} us: {:?}", phase_us, (m.mean(), m.spread(), m.least(), m.reads, m.late, m.kept));
        assert!((m.reads as f64 / steps - 1.0).abs() <= 0.01, "one read a step, {}", what);
        assert!(m.spread() <= 0.015 && m.least() >= 0.95, "even records a picture, {}", what);
        assert!(m.late == 0 && m.doubled == 0 && m.kept == 0, "late, doubled or kept, {}", what);
        let before = records_s(&run(&AUTO, phase_us, false));
        assert!(records_s(&m) >= 0.9 * before, "records a second {} against {}, {}", records_s(&m), before, what);
    }
}

// Break it catches (#998, the locked grant): a batch aimed at a step of its own granted seven eighths of the workers'
// step (`STEP_SHARE`, room for a way besides the drawing that a locked batch does not take in the workers' step). One
// batch a step then reads seven eighths of what the workers draw: Dots On at the reference view 26 records a step, 845
// a second as on the unit (844), where its read allows 28; a view the workers bound 139 records a step. With the whole
// step (`LOCKED_SHARE`): 28 a step, 910 a second, and 159 a step (+14 %); each step one batch of even records, none
// late: the board reads the way besides the drawing before the workers' deadline (`ledger::way_ns`; without it, in this model half the
// steps of the view the workers bound were late, the intake left out of the lead).
#[test]
fn a_locked_batch_carries_a_whole_step_of_the_workers_drawing() {
    for (v, at_7_8, whole) in [(&ON, 26.0, 28.0), (&DRAWN, 139.0, 159.0)] {
        for phase_us in (0..v.trigger_us).step_by(10) {
            let m = run(v, phase_us, true);
            let what = format!("phase {} us: {:?}", phase_us, (m.mean(), m.spread(), m.reads, m.late, m.kept));
            assert!(m.pictures.len() as u64 == STEPS - WARM && m.spread() <= 0.01, "one even batch a step, {}", what);
            assert!(m.late == 0 && m.doubled == 0, "late or doubled, {}", what);
            assert!((m.mean() - whole).abs() < 1.0, "the whole step's {} records, {}", whole, what);
            let before = run_with(v, phase_us, true, ledger::STEP_SHARE, (false, true));
            assert!((before.mean() - at_7_8).abs() < 1.0, "seven eighths: {}, {}", before.mean(), what);
        }
    }
}

/// 1 ch 5 ns/div Dots as the unit showed it under the lock with seven eighths (some 352 records a step, 11,451 a second;
/// main 15.8 k with the thread drawing in its fills): records of 64 points, read in a few us each, a trigger every 10 us,
/// at most 1,000 a batch, the workers bound.
const SHORT: View =
    View { trigger_us: 10, grant: 1_000, cost_us: 229, read_us: 300, frame_us: 2, intake_us: 1_000, arm_us: 100 };

// Break it catches (#998, the thread's drawing in its fills): a locked grant that leaves out what the acquisition thread
// draws for the workers while the next batch's ring fills (main drew the frames of the last batch there, on a big core,
// and showed 15.8 k records a second at 1 ch 5 ns/div where the lock with seven eighths showed 11.5 k), or one that
// counts the whole fill whatever the read of the records it grants takes from it (a view bound by its read then reads
// past its slot). In the model: the whole step alone 403 records a step at 1 ch 5 ns/div, with the thread's drawing
// 491 (15,900 a second); Dots On, the view the workers bound and Dots Auto as without it, none late.
#[test]
fn the_thread_s_drawing_in_its_fills_counts_in_a_locked_grant() {
    for (v, without, with) in [(&SHORT, 403.0, 491.0), (&DRAWN, 159.0, 159.0), (&ON, 28.0, 28.0), (&AUTO, 54.0, 54.0)] {
        for phase_us in (0..v.trigger_us).step_by((v.trigger_us as usize / 5).max(1)) {
            let m = run(v, phase_us, true);
            let what = format!("phase {} us: {:?}", phase_us, (m.mean(), m.spread(), m.reads, m.late, m.kept));
            assert!(m.pictures.len() as u64 == STEPS - WARM && m.spread() <= 0.01, "one even batch a step, {}", what);
            assert!(m.late == 0 && m.doubled == 0, "late or doubled, {}", what);
            assert!((m.mean() - with).abs() < 1.5, "{} records with the thread's drawing, {}", with, what);
            let alone = run_with(v, phase_us, true, ledger::LOCKED_SHARE, (false, true));
            assert!((alone.mean() - without).abs() < 1.5, "{} without, {}", alone.mean(), what);
        }
    }
}

/// Dots Auto at the reference view as the DHO924S showed it under the lock (2026-12-09): live compression, armed fresh,
/// the ring holding some 70 records within the least fill, and a read of some 0.44 ms a record: some 70 records read
/// for 31 ms, more than a step with the way before the fill.
const AUTO_UNIT: View =
    View { trigger_us: 57, grant: 250, cost_us: 100, read_us: 1_000, frame_us: 440, intake_us: 2_000, arm_us: 600 };

// Break it catches (#998, Dots Auto on the DHO924S: each read later than the one before by some 7 ms, a step without
// its batch every sixth, 13 % of the steps late): a batch armed with every frame its plan allows whatever its read
// takes. In the model without the bound 13 % of the steps late or kept; with it one read a step of some 50 records,
// none late or kept.
#[test]
fn a_batch_bounded_by_its_read_keeps_its_step() {
    let steps = (STEPS - WARM) as f64;
    for phase_us in (0..AUTO_UNIT.trigger_us).step_by(10) {
        let m = run(&AUTO_UNIT, phase_us, true);
        let what = format!("phase {} us: {:?}", phase_us, (m.mean(), m.spread(), m.reads, m.late, m.kept));
        assert!((m.reads as f64 / steps - 1.0).abs() <= 0.01, "one read a step, {}", what);
        assert!(m.late == 0 && m.kept == 0 && m.spread() <= 0.02, "none late or kept, even, {}", what);
        let free = run_with(&AUTO_UNIT, phase_us, true, ledger::LOCKED_SHARE, (true, false));
        assert!(free.late + free.kept > (steps * 0.05) as u64, "without the bound: late {:?}", (free.late, free.kept));
    }
}
