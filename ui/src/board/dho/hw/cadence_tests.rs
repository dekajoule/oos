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
//! Views fitted to the standard views of the DHO924S (main's and one batch a step's records a second, 2026-12-08/09),
//! with the read-out buffers and the workers drawing one batch after the other: Dots On at the reference view, 1 ch
//! 1 us/div Dots and Auto, 1 ch 5 ns/div, 4 ch 1 us/div, 1 ch 1 ms/div at 100 k (`REF_ON` to `MS1`), for K batches a
//! step (`ReadCost::split`) against main and against one.

use super::plan;
use crate::drawpipe::ledger::{self, Ledger};
use crate::pacing::Snapshot;

const PERIOD_US: u64 = 30_770;
const WORKERS: u64 = 3;
/// Steps of a run, and those before its pictures count: past the board's choice (`plan::SETTLE` reads and the lock's
/// trials, two windows of `plan::TRIAL_US` each, the second `plan::TRIAL_AGAIN_US` after the first where it keeps the
/// lock) and a second more for the smoothed measures, as the unit's measurements
/// start seconds after the settings.
const WARM: u64 = plan::SETTLE as u64 + (4 * plan::TRIAL_US + plan::TRIAL_AGAIN_US) / PERIOD_US + 40;
const STEPS: u64 = WARM + 320;

/// A view of the model: a record in the ring every `trigger_us` from the arm on, at most `grant` records (the board's
/// plan) and what the workers admit of them drawing at `cost_us` each (one worker), read in `read_us` and `frame_us`
/// more a record, taken in `intake_us`, and armed `arm_us` before the call after the intake of the batch before; its
/// record `depth` points (0: Auto) at `tdiv` per division (one channel). With `pool` read-out buffers (0: none
/// modelled) the workers draw the batches one after the other, and a batch is read only once one buffer is back (the
/// funding, `plan::fund`). Once the settings are cut, a locked batch arms up to `lifted` (`plan::lifted`: the frame
/// ring where the 4 MB read bounds `grant`). Its read is scattered by `jitter_us` either way.
struct View {
    trigger_us: u64,
    grant: u64,
    cost_us: u64,
    read_us: u64,
    frame_us: u64,
    intake_us: u64,
    arm_us: u64,
    tdiv: f64,
    depth: i128,
    pool: usize,
    lifted: u64,
    jitter_us: u64,
}

/// The view of the author's model (the module's head).
const MODEL: View = View {
    trigger_us: 1_020,
    grant: 57,
    cost_us: 300,
    read_us: 300,
    frame_us: 20,
    intake_us: 500,
    arm_us: 100,
    tdiv: 5e-6,
    depth: 0,
    pool: 0,
    lifted: 0,
    jitter_us: 100,
};

/// Dots Auto at the reference view as the unit showed it with #1016 (some 110 records a batch, 16.5 batches a second,
/// the 25 ms fill): live compression (k 15, 9.4 kB a record), armed fresh each batch, the ring filling every 0.22 ms,
/// and a read the FPGA's play of every sample bounds (70 k samples at some 250 MSa/s: 0.28 ms a record), longer than a
/// step from some 105 records on.
const AUTO: View = View {
    trigger_us: 220,
    grant: 250,
    cost_us: 100,
    read_us: 1_000,
    frame_us: 280,
    intake_us: 2_000,
    arm_us: 600,
    tdiv: 5e-6,
    depth: 0,
    pool: 0,
    lifted: 0,
    jitter_us: 100,
};

/// Dots On at the reference view as the unit showed it: raw records (141 kB) read at some 170 MB/s (0.83 ms a record),
/// at most 28 a batch (the 4 MB read), drawn at a cost the workers admit 26 of in seven eighths of a step, armed ahead.
const ON: View = View {
    trigger_us: 220,
    grant: 28,
    cost_us: 3_050,
    read_us: 300,
    frame_us: 830,
    intake_us: 500,
    arm_us: 100,
    tdiv: 5e-6,
    depth: 0,
    pool: 0,
    lifted: 55,
    jitter_us: 100,
};

/// A view the workers bound (1 ch 1 us/div Dots as the unit showed it under the lock with seven eighths: some 140
/// records a step, 4,548 a second): short raw records (25 kB) coming fast, read at 0.15 ms each, at most 500 a batch.
const DRAWN: View = View {
    trigger_us: 20,
    grant: 500,
    cost_us: 577,
    read_us: 300,
    frame_us: 150,
    intake_us: 1_000,
    arm_us: 100,
    tdiv: 5e-6,
    depth: 0,
    pool: 0,
    lifted: 0,
    jitter_us: 100,
};

/// What a run gave: records of each new picture, reads, steps, batches published after their target, merges of two
/// batches or more, steps that kept their picture.
#[derive(Debug, Default)]
struct Model {
    pictures: Vec<u64>,
    /// the most batches a step of any batch
    per_step: u32,
    reads: u64,
    late: u64,
    doubled: u64,
    kept: u64,
    /// the board's choice at the end of the run (`ReadCost::off`; None: not decided)
    off: Option<bool>,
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
/// loop (`seq::acquire_batch_planned`), a look at the ring every 200 us, and the records in it then; with records
/// `record_us` long, no wait for one that cannot come before the fill ends (`Fill::can_come`).
fn fill_end(fill: oos_hal::dho::seq::Fill, first: u64, trigger_us: u64, (grant, record_us): (u64, u64)) -> (u64, u64) {
    let mut now = first;
    loop {
        let count = ((now - first) / trigger_us + 1).min(grant);
        if !fill.goes_on(now - first, count as u32, grant as u32) || !fill.can_come(count as u32, record_us, 0) {
            return (now, count);
        }
        now += 200;
    }
}

/// `fill_end` of a fill looked at from `looked`, its first record in the ring at `first` (`acq.flow`: armed ahead at
/// once, the records that came before the call there already).
fn fill_from(fill: oos_hal::dho::seq::Fill, (first, looked): (u64, u64), trigger_us: u64, g: (u64, u64)) -> (u64, u64) {
    let (grant, record_us) = g;
    let mut now = looked;
    loop {
        let count = ((now - first) / trigger_us + 1).min(grant);
        let goes_on = fill.goes_on(now - looked, count as u32, grant as u32);
        if !goes_on || !fill.can_come(count as u32, record_us, looked - first) {
            return (now, count);
        }
        now += 200;
    }
}

/// One run of `v` from the trigger phase `phase_us`, `locked` with this change's fill and aim, else as main was before
/// it: the fill planned when the acquisition is called, up to 25 ms after the first record, ended early where the
/// source's deadline is sooner, never held; the target from the source plan with the 25 ms fill, several batches a
/// step.
fn run(v: &View, phase_us: u64, locked: bool) -> Model {
    let share = if locked { ledger::LOCKED_SHARE } else { ledger::STEP_SHARE };
    run_with(v, phase_us, locked, share, (locked, locked, locked))
}

/// `run` locked, with the board's choice to leave the lock off for a view (`ReadCost::split`, K 0).
fn run_chosen(v: &View, phase_us: u64) -> Model {
    run_lock(v, phase_us, true, ledger::LOCKED_SHARE, (true, true, true), true)
}

/// `run` with the workers' grant (`ledger::ceiling`, nothing unclaimed: armed ahead) at the step share `share` (a K-th
/// of it for one of K batches a step), and with `help` the acquisition thread drawing for the workers in its held
/// fills, counted in the grant (`Ask::help_ns`: the fills before) and in the drawing of the batch the fill after it
/// helps with; with `bound` the records a batch arms bounded by its read in the step (`ReadCost::frames`), with
/// `split` K batches a step where they carry more (`ReadCost::split`, from the ring and the grant measured as the
/// board does, `Slot::read_done`). Locked, a step's merge shows the batches aimed at it once all of them are published
/// (`drawpipe::later`: held for their step, and for the others of it), and those due before it that came late.
fn run_with(v: &View, phase_us: u64, locked: bool, share: (u64, u64), with: (bool, bool, bool)) -> Model {
    run_lock(v, phase_us, locked, share, with, false)
}

/// `run_with`, with `choose` the board's choice to leave the lock off (else kept on): its batches from then on as
/// main's.
fn run_lock(v: &View, phase_us: u64, locked: bool, share: (u64, u64), with: (bool, bool, bool), choose: bool) -> Model {
    let ((help, bound, split), cap) = (with, v.grant as u32);
    let p = oos_hal::dho::hz::prep(1, oos_hal::dho::seq::tdiv_fs(v.tdiv), v.depth, 0);
    let record_us = plan::record_ns(&p) / 1000;
    let (ledger, mut read_cost, mut s) = (Ledger::new(), plan::ReadCost::default(), Scatter(phase_us + 1));
    let held_us = plan::HELD_STEPS * PERIOD_US;
    let start = |k: u64| k * PERIOD_US;
    let snap = |now: u64| Snapshot {
        step: now / PERIOD_US,
        next_ns: start(now / PERIOD_US + 1) * 1000,
        period_ns: PERIOD_US * 1000,
    };
    // (publication, records, target, locked) of every batch; when the workers are free (`pool`)
    let mut batches: Vec<(u64, u64, u64, bool)> = Vec::new();
    let (mut armed_at, mut read_end, mut free_at, mut most_k) = (PERIOD_US, None, 0, 0);
    // `acq.flow`: the next batch armed `arm_us` after the read, its acquisition called after the intake (`ring_at`)
    let (flow, mut ring_at) = (locked && FLOW.with(|f| f.get()), None);
    plan::force_flow(Some(flow));
    while armed_at < start(STEPS + 2) {
        // the admission, at the arm: the grant, the workers' lead over it and a scattered backlog, their target
        // the lock kept on unless the board's choice is modelled (new settings measured anew reset it)
        read_cost.off = if choose { read_cost.off } else { Some(false) };
        let lifted = if v.lifted > 0 { v.lifted as u32 } else { cap };
        let (source_us, help_us, most, k) = read_cost.ask(1, PERIOD_US);
        // an aimed batch asks for what a locked batch may arm (`plan::lift`), its fill's time setting its records
        let lift = locked && k > 0 && split;
        // K 0: the board left the lock off, this batch as main's
        let locked = locked && k > 0;
        most_k = most_k.max(k);
        let (help, share) = if locked || !choose { (help, share) } else { (false, ledger::STEP_SHARE) };
        let help_us = if help { help_us } else { 0 };
        let (most, k) = match (split, bound) {
            (true, _) => (most, k.max(1)),
            (false, true) => (read_cost.frames(1, PERIOD_US), 1),
            (false, false) => (u32::MAX, 1),
        };
        let read_ns = read_cost.planned_us(1, 1) * 1000;
        let at = ((share.0, share.1 * k as u64), help_us * 1000, read_ns);
        read_cost.planned(if lift { lifted } else { cap });
        let asked = if lift { lifted } else { cap }.min(most.max(5));
        let grant = ledger::ceiling(at, asked, 5, WORKERS as usize, PERIOD_US * 1000, cost(v), 0);
        let grant = grant.expect("a grant");
        read_cost.grant(grant, (asked, k));
        let grant = grant as u64;
        let lead_us = (grant + s.us(5, 4)) * v.cost_us / WORKERS;
        let (target, lead_us) = if locked {
            // the source planned a held step longer (`plan::admit`), read that much before its deadline (`Slot::new`)
            let read_us = if flow { source_us } else { read_cost.planned_us(1, 1) };
            let pre = (record_us + read_us + lead_us + held_us) * 1000;
            let admitted = ring_at.unwrap_or(armed_at);
            let t = ledger::target(snap(admitted), admitted * 1000, pre).expect("a step clock");
            let (t, lead) = match read_cost.flow {
                true => ledger.step_shared(t, lead_us * 1000),
                false => ledger.step_for(t, lead_us * 1000, (k as u64, PERIOD_US * 1000)),
            };
            (t, lead / 1000)
        } else {
            let pre = (record_us + (grant - 1) * record_us).min(record_us + 25_000) + lead_us;
            (ledger::target(snap(armed_at), armed_at * 1000, pre * 1000).expect("a step clock"), lead_us)
        };
        // the board's slot: the way besides the drawing before the workers' deadline (`Reserved::source_left_ns`)
        let way_us = if locked { ledger::way_ns(PERIOD_US * 1000) / 1000 + held_us } else { 0 };
        let due = start(target).saturating_sub(lead_us + way_us);
        let call = armed_at + v.arm_us;
        // the first record after the arm (`acq.flow`: armed right after the read, looked at from the call on)
        let ring = ring_at.unwrap_or(call);
        let first = (ring.saturating_sub(phase_us)).div_ceil(v.trigger_us) * v.trigger_us + phase_us + record_us;
        let (first, looked) = (first.min(call.max(first)), call.max(first));
        let fill = if locked {
            let mut f = plan::planned_fill(&p, Some(due), looked, read_cost.plan(1), (PERIOD_US, k));
            f.hold &= !flow;
            f
        } else {
            let wait = (25_000u64).min(due.saturating_sub(call).saturating_sub(record_us));
            oos_hal::dho::seq::Fill { wait_us: wait, hold: false, frame_ns: 0, least_us: 0, full_us: 0 }
        };
        let (mut end, mut records) = fill_from(fill, (first, looked), v.trigger_us, (grant, record_us));
        // the funding: read only once a buffer is back, the batch `pool - 1` before this one published
        let funded = v.pool.checked_sub(1).and_then(|n| batches.len().checked_sub(n)).map_or(0, |i| batches[i].0);
        if funded > end {
            (end, records) = (funded, ((funded - first) / v.trigger_us + 1).min(grant));
        }
        // frames 0 and 1 of a long batch are left out unseen and not read (`seq::unread_lead`) where `UNREAD` is on
        let lead = if UNREAD.with(|u| u.get()) { unread(records) } else { 0 };
        let read = s.us(v.read_us + v.frame_us * (records - lead), v.jitter_us);
        // the board measures held fills only, those that went past their slot to their end too (`Slot::read_done`)
        if locked || !choose {
            read_cost.took(1, read, records as u32, end - looked);
            read_cost.prep(read_end.map(|e: u64| looked.saturating_sub(e)), (end + read).saturating_sub(due));
            // the ring from its start: full with its grant, or to the fill's end
            let full = if records == grant { (first + (grant - 1) * v.trigger_us).min(end) } else { end };
            let ring_ns = full.saturating_sub(ring) * 1000 / records.max(1);
            read_cost.ring(read_end.map(|e: u64| ring.saturating_sub(e)), ring_ns);
        }
        read_end = Some(end + read);
        // every read counts in the lock's trial, the records the model shows (`ReadCost::trial_read`); the screen's
        // late pictures are not modelled (the trial's own test has them)
        read_cost.trial_read(1, end + read, (records as u32, (0, 0)));
        let intake = s.us(v.intake_us, 200);
        // drawn by the workers, and by this thread in the next fill
        let helps_us = if help { (end - first).min(PERIOD_US) } else { 0 };
        let draw_us = records * v.cost_us * PERIOD_US / (WORKERS * PERIOD_US + helps_us);
        let from = if v.pool > 0 { (end + read + intake).max(free_at) } else { end + read + intake };
        let published = from + s.us(draw_us, 1_000);
        free_at = published;
        batches.push((published, records, target, locked));
        armed_at = end + read + intake;
        ring_at = flow.then_some(end + read + v.arm_us);
    }
    plan::force_flow(None);
    let shown_at = |b: &(u64, u64, u64, bool)| (b.0.div_ceil(PERIOD_US)).max(if b.3 { b.2 } else { 0 });
    // locked: the batches aimed at a step go together, once the last of them is published (`drawpipe::later`)
    let group = |b: &(u64, u64, u64, bool)| batches.iter().filter(|o| o.3 && o.2 == b.2).map(shown_at).max();
    let at: Vec<u64> = batches.iter().map(|b| if b.3 { group(b).unwrap_or(0) } else { shown_at(b) }).collect();
    let mut m = Model { per_step: most_k, off: read_cost.off, ..Default::default() };
    for k in WARM..STEPS {
        let new: Vec<_> = batches.iter().zip(&at).filter(|(_, &a)| a == k).map(|(b, _)| *b).collect();
        m.reads += new.len() as u64;
        m.late += new.iter().filter(|b| k > b.2).count() as u64;
        // two batches or more in one picture (locked: batches meant for different steps)
        m.doubled += if locked { new.windows(2).any(|w| w[0].2 != w[1].2) } else { new.len() > 1 } as u64;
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

thread_local! {
    /// whether a locked run reads with `acq.flow` (`plan::flows`): its batches back to back, each armed right after the
    /// read before, aimed at the step its own read makes
    static FLOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// whether the read leaves out the frames of a long batch that are left out unseen, as the board's does. Off for
    /// the views above, whose records a step were fitted to the unit before it did (the workers' drawing in them is
    /// counted for every frame of the batch, which the two unread ones never cost); on in the test of what it gains
    static UNREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The frames of a batch of `records` that its read-out leaves unread (`seq::unread_lead`, the board's batch plan).
fn unread(records: u64) -> u64 {
    let s = oos_hal::dho::seq::Settings { lead_unread: true, ..Default::default() };
    oos_hal::dho::seq::unread_lead(&s, records as u32) as u64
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
// step (`LOCKED_SHARE`) and the settings cut with a thirty-second to spare (`ReadCost::split`): 27 a step, 877 a
// second, and 159 a step (+14 %); each step one batch of even records, none late: the board reads the way besides the
// drawing before the workers' deadline (`ledger::way_ns`; without it, in this model half the steps of the view the
// workers bound were late, the intake left out of the lead).
#[test]
fn a_locked_batch_carries_a_whole_step_of_the_workers_drawing() {
    for (v, at_7_8, whole) in [(&ON, 26.0, 28.0), (&DRAWN, 139.0, 159.0)] {
        for phase_us in (0..v.trigger_us).step_by(10) {
            let m = run(v, phase_us, true);
            let what = format!("phase {} us: {:?}", phase_us, (m.mean(), m.spread(), m.reads, m.late, m.kept));
            assert!(m.pictures.len() as u64 == STEPS - WARM && m.spread() <= 0.01, "one even batch a step, {}", what);
            assert!(m.late == 0 && m.doubled == 0, "late or doubled, {}", what);
            assert!((m.mean() - whole).abs() < 1.0, "the whole step's {} records, {}", whole, what);
            let before = run_with(v, phase_us, true, ledger::STEP_SHARE, (false, true, false));
            assert!((before.mean() - at_7_8).abs() < 1.0, "seven eighths: {}, {}", before.mean(), what);
        }
    }
}

/// 1 ch 5 ns/div Dots as the unit showed it under the lock with seven eighths (some 352 records a step, 11,451 a
/// second; main 15.8 k with the thread drawing in its fills): records of 64 points, read in a few us each, a trigger
/// every 10 us, at most 1,000 a batch, the workers bound.
const SHORT: View = View {
    trigger_us: 10,
    grant: 1_000,
    cost_us: 229,
    read_us: 300,
    frame_us: 2,
    intake_us: 1_000,
    arm_us: 100,
    tdiv: 5e-6,
    depth: 0,
    pool: 0,
    lifted: 0,
    jitter_us: 100,
};

// Break it catches (#998, the thread's drawing in its fills): a locked grant that leaves out what the acquisition
// thread draws for the workers while the next batch's ring fills (main drew the frames of the last batch there, on a
// big core, and showed 15.8 k records a second at 1 ch 5 ns/div where the lock with seven eighths showed 11.5 k), or
// one that counts the whole fill whatever the read of the records it grants takes from it (a view bound by its read
// then reads past its slot). In the model: the whole step alone 403 records a step at 1 ch 5 ns/div, with the thread's
// drawing 487 (15,800 a second); the view the workers bound as without it, Dots On and Dots Auto a record or two
// fewer (their reads bound them, cut with a thirty-second to spare); none late.
#[test]
fn the_thread_s_drawing_in_its_fills_counts_in_a_locked_grant() {
    for (v, without, with) in [(&SHORT, 403.0, 490.0), (&DRAWN, 159.0, 159.0), (&ON, 28.0, 27.0), (&AUTO, 54.0, 54.0)] {
        for phase_us in (0..v.trigger_us).step_by((v.trigger_us as usize / 5).max(1)) {
            let m = run(v, phase_us, true);
            let what = format!("phase {} us: {:?}", phase_us, (m.mean(), m.spread(), m.reads, m.late, m.kept));
            assert!(m.pictures.len() as u64 == STEPS - WARM && m.spread() <= 0.01, "one even batch a step, {}", what);
            assert!(m.late == 0 && m.doubled == 0, "late or doubled, {}", what);
            assert!((m.mean() - with).abs() < 1.5, "{} records with the thread's drawing, {}", with, what);
            let alone = run_with(v, phase_us, true, ledger::LOCKED_SHARE, (false, true, false));
            assert!((alone.mean() - without).abs() < 1.5, "{} without, {}", alone.mean(), what);
        }
    }
}

/// Dots Auto at the reference view as the DHO924S showed it under the lock (2026-12-09): live compression, armed fresh,
/// the ring holding some 70 records within the least fill, and a read of some 0.44 ms a record: some 70 records read
/// for 31 ms, more than a step with the way before the fill.
const AUTO_UNIT: View = View {
    trigger_us: 57,
    grant: 250,
    cost_us: 100,
    read_us: 1_000,
    frame_us: 440,
    intake_us: 2_000,
    arm_us: 600,
    tdiv: 5e-6,
    depth: 0,
    pool: 0,
    lifted: 0,
    jitter_us: 100,
};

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
        let free = run_with(&AUTO_UNIT, phase_us, true, ledger::LOCKED_SHARE, (true, false, false));
        assert!(free.late + free.kept > (steps * 0.05) as u64, "without the bound: late {:?}", (free.late, free.kept));
    }
}

/// 1 ch 1 us/div Auto (the standard views of the bench, DHO924S, 2026-12-08/09): records of some 28 kB, at most some
/// 140 a batch (the 4 MB read), a trigger every 20 us, the read 0.12 ms a record; main 6,763 records a second (208 a
/// step, some 1.5 batches), one batch a step 4,541 (140, the read's bound). Three read-out buffers, the workers drawing
/// one batch after the other.
const US1_AUTO: View = View {
    trigger_us: 20,
    grant: 140,
    cost_us: 300,
    read_us: 300,
    frame_us: 118,
    intake_us: 1_000,
    arm_us: 100,
    tdiv: 1e-6,
    depth: 0,
    pool: 3,
    lifted: 448,
    jitter_us: 100,
};

/// 1 ch 1 us/div Dots: as Auto, drawn at a cost the workers bound to main's 5,923 a second (182 a step); one batch a
/// step 4,548 (140).
const US1_DOTS: View = View { cost_us: 507, ..US1_AUTO };

/// Dots On at the reference view as the DHO924S showed it (2026-12-08/09): at most 26 records a batch (the 4 MB read),
/// main some 1,200 a second (a batch every 21.7 ms: the ring 0.2 ms and the read 0.6 ms a record), one batch a step
/// 844.
const REF_ON: View = View {
    trigger_us: 200,
    grant: 26,
    cost_us: 2_300,
    read_us: 300,
    frame_us: 600,
    intake_us: 500,
    arm_us: 100,
    tdiv: 5e-6,
    depth: 0,
    pool: 3,
    lifted: 55,
    jitter_us: 100,
};

/// 1 ch 5 ns/div Dots: records of a few points, a trigger every 10 us, at most 1,000 a batch, the workers bound; main
/// 14,858 a second (457 a step), one batch a step 13,485 (415).
const NS5: View = View {
    trigger_us: 10,
    grant: 1_000,
    cost_us: 202,
    read_us: 300,
    frame_us: 2,
    intake_us: 1_000,
    arm_us: 100,
    tdiv: 5e-9,
    depth: 0,
    pool: 3,
    lifted: 0,
    jitter_us: 100,
};

/// 4 ch 1 us/div Dots: the workers bound; main 4,044 a second (124 a step), one batch a step 4,426 (136).
const CH4_US1: View = View { grant: 140, cost_us: 679, frame_us: 100, ..US1_AUTO };

/// 1 ch 1 ms/div, 100 k points: records of 10 ms, one every 16 ms, read at 1.2 ms each; main 46 a second (1.4 a step),
/// one batch a step 41 (1.26), 16 % late.
const MS1: View = View {
    trigger_us: 16_000,
    grant: 50,
    cost_us: 3_000,
    read_us: 300,
    frame_us: 1_200,
    intake_us: 1_000,
    arm_us: 100,
    tdiv: 1e-3,
    depth: 100_000,
    pool: 3,
    lifted: 0,
    jitter_us: 100,
};

// Break it catches (#998, the fork's time-bounded fill; the DHO924S on `2cd768705`: 1 ch 1 us/div Dots 4,833 records
// a second against main's 5,923, Auto 5,173 against 6,763, with a count fixed for the settings; on `f6d54bbd3` 4,541
// with one batch of the 4 MB plan a step): a locked batch bounded by the 4 MB of one read where the step fits more, a
// fill that waits past its slot for a count, or a ceiling below what the step's way, ring and read fit. In the model,
// at every phase of the trigger and with the read scattered by 0.1 or 2 ms: one batch a step, none late or kept, the
// records of a picture within 1 % of each other (SD), at least main's records a second less 3 % (1 ch 1 us/div Auto
// some 212 a step, Dots the workers' 182, 4 ch 1 us/div 145, the reference view 37), and a fifth more than one batch of
// the 4 MB plan a step where that plan bounds it.
#[test]
fn the_time_bounded_fill_reads_main_s_records_a_second() {
    let steps = STEPS - WARM;
    for (v, plan_bound) in [(&REF_ON, true), (&US1_AUTO, true), (&US1_DOTS, true), (&CH4_US1, false)] {
        for jitter_us in [100, 2_000] {
            let v = View { jitter_us, ..*v };
            for phase_us in (0..v.trigger_us).step_by((v.trigger_us as usize / 8).max(1)) {
                let m = run(&v, phase_us, true);
                let what = format!("phase {} us: {:?}", phase_us, (m.mean(), m.spread(), m.reads, m.late, m.kept));
                assert!(m.reads == steps && m.pictures.len() as u64 == steps, "one batch a step, {}", what);
                // the records follow the trigger and the read's scatter: within 1 % (SD) at 1 us/div, the least 0.9 of
                // the median; 4 % and 0.8 at the reference view (some 37 a picture: one record is 2.7 %) or where the
                // read scatters by 2 ms
                let (even, least) = if jitter_us > 100 || v.trigger_us >= 100 { (0.04, 0.8) } else { (0.01, 0.9) };
                let what = format!("{} least {}", what, m.least());
                assert!(m.spread() <= even && m.least() >= least, "even records each picture, {}", what);
                assert!(m.late == 0 && m.kept == 0 && m.doubled == 0, "late, kept or mixed, {}", what);
                let (main, one) =
                    (run(&v, phase_us, false), run_with(&v, phase_us, true, ledger::LOCKED_SHARE, (true, true, false)));
                assert!(records_s(&m) >= 0.97 * records_s(&main), "0.97 of main's {}, {}", records_s(&main), what);
                let more = records_s(&m) >= 1.2 * records_s(&one);
                assert!(more || !plan_bound, "one of the plan a step: {}, {}", records_s(&one), what);
            }
        }
    }
}

// Break it catches (#998, option C): K batches a step where they carry no more records than one (the workers bound
// 1 ch 5 ns/div and 4 ch 1 us/div, the read Dots Auto, the views of the tests above), or by less than an eighth (Dots
// On at the author's view and as the unit showed it, one of 27 or 28 against two of some 15): there each batch's way
// would come K times a step for the same records or a few more. One batch a step, as many reads as before. (1 ch
// 1 ms/div at a record every 16 ms is cut to a few records a batch only where the board does not leave the lock off,
// `the_lock_is_off_only_where_it_costs_records_without_evening_the_pictures`.)
#[test]
fn one_batch_a_step_stays_where_more_carry_no_more() {
    for v in [&NS5, &CH4_US1, &MODEL, &AUTO, &ON, &DRAWN, &SHORT, &AUTO_UNIT] {
        for phase_us in (0..v.trigger_us).step_by((v.trigger_us as usize / 4).max(1)) {
            let (m, one) =
                (run(v, phase_us, true), run_with(v, phase_us, true, ledger::LOCKED_SHARE, (true, true, false)));
            let what = format!("phase {}: {} against {}", phase_us, m.mean(), one.mean());
            assert!(m.per_step == 1 && m.reads == one.reads, "one batch a step as before, {}", what);
        }
    }
}

/// The gate view (1 kHz, 500 us/div, 100 k, Dots On): records of 5 ms some 8 ms apart, about three a step; locked 96
/// records a second on the DHO924S against main's 83 (2026-12-09).
const GATE: View = View { trigger_us: 8_000, tdiv: 5e-4, ..MS1 };

// Break it catches (#998, the lock per view): the lock kept where it costs records without evening the pictures (1 ch 5
// ns/div, the workers bound and the read short: 9 % fewer records a second locked on the DHO924S; 1 ch 1 ms/div at 100
// k, a record every 16 ms: 1 or 2 records a picture locked, 11 % fewer and 16 % late). Off, a view runs as main: its
// records a second within 3 % of main's in the model. The views the board leaves to the trial of the lock are
// `the_lock_stays_only_where_it_reads_as_many_records_as_the_free_run`.
#[test]
fn the_lock_is_off_only_where_it_costs_records_without_evening_the_pictures() {
    for v in [&NS5, &MS1, &GATE] {
        for phase_us in (0..v.trigger_us).step_by((v.trigger_us as usize / 4).max(1)) {
            let (m, main) = (run_chosen(v, phase_us), run(v, phase_us, false));
            let (r, rm) = (records_s(&m), records_s(&main));
            assert!((r / rm - 1.0).abs() <= 0.03, "off: {} against main's {}, phase {}", r, rm, phase_us);
            assert!(m.pictures != run(v, phase_us, true).pictures, "the lock off, phase {}", phase_us);
        }
    }
}

// Break it catches (the fill's wait past the last record that can come): the model's loop without `Fill::can_come`,
// whose unheld fill of 25 ms for records of 16 ms, one every 16 ms, ran to 25 ms for a third record that is due at 32.
// Its trigger grid (a record each 16 ms whatever the arm) does not show the gain in records a second.
#[test]
fn the_models_fill_ends_with_the_last_record_that_can_come() {
    let rule = oos_hal::dho::seq::Fill { wait_us: 25_000, hold: false, frame_ns: 0, least_us: 0, full_us: 0 };
    assert_eq!(fill_end(rule, 0, 16_000, (20, 16_000)), (16_000, 2));
    // records of 1 ms every 1 ms: all of the wait, and the ring is full sooner than its end
    assert_eq!(fill_end(rule, 0, 1_000, (20, 1_000)).1, 20);
    // held, it runs to its end whatever the ring holds
    let held = oos_hal::dho::seq::Fill { hold: true, ..rule };
    assert_eq!(fill_end(held, 0, 16_000, (20, 16_000)), (25_000, 2));
}

/// 4 ch 10 us/div as a DHO804 showed it (2026-12-10; 719 records a second before the lock, 614 locked): records of
/// 250 kB read at some 1.2 ms each, at most 16 a batch by the 4 MB read (50 lifted), a trigger every 110 us; the read
/// bounds it, a step holds some 21.
const CH4_US10: View = View {
    trigger_us: 110,
    grant: 16,
    cost_us: 2_000,
    read_us: 300,
    frame_us: 1_200,
    intake_us: 1_000,
    arm_us: 100,
    tdiv: 1e-5,
    depth: 0,
    pool: 3,
    lifted: 50,
    jitter_us: 100,
};

// Break it catches (the lock per view by its rate; 2026-12-10, against main before the lock: 1 ch 200 ns/div -42 %, the
// 4 ch 1 us/div family -16 to -30 %, 4 ch 10 us/div -15 % on a DHO804; 1 ch 5 ns/div -9 %, 1 ch 1 us/div Dots On -17 %,
// 4 ch 1 us/div Dots -9 % and Auto -17 % on the DHO924S; only 1 ch 1 us/div Auto, compressed, +15 %): one batch a step
// held to its slot kept wherever the proxies (`few`, the workers with a short read) do not turn it off, whatever it
// reads against the free run. With the trial (`plan::Trial`: a window locked, one free, the lock kept where it reads at
// least 97 % of the free run's records a second): the views whose step the lock leaves short of the free run's records
// in the model (Dots Auto at the reference view, as #1016 and the DHO924S showed it; the view the workers bound; 4 ch
// 10 us/div) run free, within 3 % of main's records a second, where locked they read 4 to 13 % fewer; the views the
// lock reads as many or more (the reference view Dots On, 1 ch 1 us/div Auto and Dots, 4 ch 1 us/div, the author's
// view) stay locked after their trial: one even batch a step, within 1 % of the lock's records a second, none late.
// Which views go free on a unit is the unit's measure, not the model's: the model's 4 ch 1 us/div gains locked where
// both units lost, and the model counts none of the screen's late pictures, which keep a faster free run locked (4 ch
// 10 us/div on the DHO924S: 33.9 % late free; `grant_tests.rs`,
// `the_lock_s_trial_keeps_it_only_where_it_reads_as_many_records_as_the_free_run`).
#[test]
fn the_lock_stays_only_where_it_reads_as_many_records_as_the_free_run() {
    let steps = STEPS - WARM;
    for v in [&AUTO, &AUTO_UNIT, &DRAWN, &CH4_US10] {
        for phase_us in (0..v.trigger_us).step_by((v.trigger_us as usize / 4).max(1)) {
            let (m, main, locked) = (run_chosen(v, phase_us), run(v, phase_us, false), run(v, phase_us, true));
            let (r, rm, rl) = (records_s(&m), records_s(&main), records_s(&locked));
            let what = format!("phase {}: {} against main's {} and locked {}", phase_us, r, rm, rl);
            assert!(rl < 0.97 * rm, "the lock costs records here, {}", what);
            assert!(m.off == Some(true) && (r / rm - 1.0).abs() <= 0.03, "free as main, {:?} {}", m.off, what);
        }
    }
    for v in [&REF_ON, &US1_AUTO, &US1_DOTS, &CH4_US1, &MODEL, &ON] {
        for phase_us in (0..v.trigger_us).step_by((v.trigger_us as usize / 4).max(1)) {
            let (m, locked) = (run_chosen(v, phase_us), run(v, phase_us, true));
            let (r, rl) = (records_s(&m), records_s(&locked));
            let what = format!("phase {}: {} against locked {}, {:?}", phase_us, r, rl, (m.reads, m.late, m.kept));
            assert!(m.off == Some(false) && (r / rl - 1.0).abs() <= 0.01, "kept, {:?} {}", m.off, what);
            assert!(m.reads == steps && m.late == 0 && m.kept == 0 && m.doubled == 0, "one batch a step, {}", what);
        }
    }
}

/// 4 ch 10 us/div under the live compression (k 7, a crop of 33 k points) as the DHO924S showed it (2026-12-10, main
/// `64abcb2bf`, two runs): the FPGA plays every sample, some 0.96 ms a record with the 0.11 ms the ring takes to fill;
/// a trigger every 110 us; one locked batch a step of 23.6 records on the mean (767 acquired a second, of which 65 the
/// two frames left out of each batch), so a step has 5.5 ms besides the records: the intake on the thread (here 3 ms),
/// the arm and the first record.
const CH4_K7: View = View {
    trigger_us: 110,
    grant: 99,
    cost_us: 2_000,
    read_us: 300,
    frame_us: 960,
    intake_us: 3_000,
    arm_us: 200,
    tdiv: 1e-5,
    depth: 0,
    pool: 3,
    lifted: 250,
    jitter_us: 300,
};

// Break it catches (records a second at 4 ch 10 us/div, 703 used against the fork's 880): the frames a long batch
// leaves out unseen (frames 0 and 1, issue #5) played and read although nothing uses them: 1.9 ms of the 30.8 ms step,
// two of the 23.6 records of its batch. Unread, the batch holds 25.6 on the mean in the model and the records used a
// second (the batch's less its two) rise by 8 to 10 %; every step still has its one batch of even records.
#[test]
fn the_frames_left_out_unseen_are_not_read_and_the_step_holds_more_records() {
    let used = |m: &Model| (m.pictures.iter().sum::<u64>() - 2 * m.pictures.len() as u64) as f64;
    let phases: Vec<u64> = (0..CH4_K7.trigger_us).step_by(27).collect();
    let (mut before, mut after) = (0.0, 0.0);
    for &phase_us in &phases {
        UNREAD.with(|u| u.set(false));
        let b = run(&CH4_K7, phase_us, true);
        UNREAD.with(|u| u.set(true));
        let a = run(&CH4_K7, phase_us, true);
        UNREAD.with(|u| u.set(false));
        let what = format!("phase {} us: {:.1} records a step before, {:.1} after", phase_us, b.mean(), a.mean());
        assert!((b.mean() - 23.6).abs() < 1.5, "the unit's 23.6 records a step, {}", what);
        assert!(a.mean() > b.mean() + 1.4, "the two frames not read make room for as many records, {}", what);
        assert!(a.reads == b.reads && a.late == 0 && a.kept == 0 && a.doubled == 0, "one batch a step, {}", what);
        assert!(a.spread() <= 0.03, "even batches, {}", what);
        let steps = (STEPS - WARM) as f64 * PERIOD_US as f64 * 1e-6;
        (before, after) = (before + used(&b) / steps, after + used(&a) / steps);
    }
    let n = phases.len() as f64;
    let gain = after / before - 1.0;
    assert!(
        (0.07..=0.12).contains(&gain),
        "records used a second {:.0} against {:.0} ({:+.1} %)",
        after / n,
        before / n,
        gain * 100.0
    );
}

// Break it catches (`acq.flow`, ADR 0121; 4 ch 10 us/div on the DHO924S, 750 records a second locked against the
// fork's 887): a fill still held to its slot with the switch on, the next batch not armed until the intake is done,
// batches that take the whole step (a step now and then without one: kept, late), or one aimed at the step after the
// last one aimed at whatever its read (the aims run ahead of the reads, the readers' places fill: one batch a step
// again). Read back to back, a step shows one batch or two, none late or kept, and the records a second rise by more
// than a tenth.
#[test]
fn batches_read_back_to_back_fill_every_step_and_read_more() {
    let steps = (STEPS - WARM) as f64;
    for phase_us in (0..CH4_K7.trigger_us).step_by(27) {
        let locked = run(&CH4_K7, phase_us, true);
        FLOW.with(|f| f.set(true));
        let m = run(&CH4_K7, phase_us, true);
        FLOW.with(|f| f.set(false));
        let what = format!(
            "phase {} us: {:.0} records a second against {:.0} locked, {:?}",
            phase_us,
            records_s(&m),
            records_s(&locked),
            (m.mean(), m.reads, m.late, m.kept, m.doubled)
        );
        assert!(m.late == 0 && m.kept == 0, "late or kept, {}", what);
        assert!(m.reads as f64 > 1.05 * steps, "more than a batch a step, {}", what);
        assert!(records_s(&m) > 1.1 * records_s(&locked), "a tenth more, {}", what);
    }
}
