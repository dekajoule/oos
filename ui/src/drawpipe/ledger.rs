// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The one reservation ledger of the draw path (ADR 0088 decisions 1 and 2, ADR 0098): every live allocation is
//! charged to exactly one owner, each owner has its own bound, a charge is taken before the allocation is produced or
//! lent, and it is released only after the last reader is done and the allocation is back where it is reused. A
//! release that fails keeps its charge, so the ledger can always say whether a stopped run is torn down (`teardown`).
//!
//! Wired: the read-out buffers of the batches, charged to `Samples` while the deposit workers read them and to
//! `Transport` while they wait, back from the readers, for the board's next read (`Home`, `Lent`, drawpipe.rs); the
//! records the board keeps beyond their batch, charged to `Retained` (`board::Kept`, through `Workers::retain`); the
//! drawers' sets of maps and the Average's runs the screen has not taken, charged to `Contribution` (`Mail`); the
//! scan-out buffers of the outputs, charged to `Presentation` from before a picture is made in one until the flip
//! after it retires it (scanout.rs). Each output widens the `Presentation` bound by the buffers it has.
//!
//! The same ledger admits the batches (draw-pipeline-plan.md, step 3b): before the board arms a long batch it asks for
//! a `Reservation`, the records it may arm (`ceiling`) funded by the `Samples` charge its read-out buffer takes when it
//! is lent, the `Retained` charge of its newest record in the queue to the screen and, in the software Average, the
//! `Contribution` charges of its runs. A fresh arm is funded before it is armed; a batch armed ahead, before it is
//! read. No read follows a reservation the ledger did not fund. `Presentation` is not funded by an admission: a full
//! output holds its picture and does not hold the source (ADR 0098). The reservation carries the batch's record
//! (`record::Record`): the screen step its batch is meant for (`target`) and each stage's deadline, frozen; later
//! reads, clock changes and missed steps never renumber them, and a merge after the target is counted late under the
//! first stage late.

use super::record::{Record, Stage};
use crate::pacing::Snapshot;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// The owners of live allocations, each with its own lifetime and bound (ADR 0098).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// the source's storage between its readers and its next read: a read-out buffer back from the workers
    Transport,
    /// read-out samples lent, unchanged, to their readers (the deposit workers) until the last one is done
    Samples,
    /// records kept beyond their batch: the queue to the screen, the record of a STOP (`board::Kept`)
    Retained,
    /// a drawer's maps not merged into the picture yet, the Average's runs not taken (drawpipe.rs: `Mail`)
    Contribution,
    /// an output's scan-out buffer, from before its picture is made until the flip after it completed (scanout.rs)
    Presentation,
}

impl Owner {
    pub const ALL: [Owner; 5] =
        [Owner::Transport, Owner::Samples, Owner::Retained, Owner::Contribution, Owner::Presentation];

    /// Whether a charge of this owner keeps a stopped run from being torn down: storage lent out of the source, which
    /// the next run's reads would reuse (ADR 0098: no early reuse). The source's own storage, the records kept and the
    /// maps drawn are copies their owner holds across a STOP until the screen takes or leaves them (stale ones by their
    /// stamp or view, as an obsolete view): the next run cannot overwrite them, and waiting for them would tie the
    /// source to the screen's pace (ADR 0098, Alternatives). They stay charged, within their bounds.
    pub fn blocks_start(self) -> bool {
        matches!(self, Owner::Samples)
    }
}

/// The ledger: per owner its bound, what is charged, and the charges it refused; the releases that failed; what its
/// admissions decided (draw-pipeline plan, step 3b, the proposed readings): the latest cap and grant (two `u32` in
/// one word, the grant 0 when declined), the arm opportunities the board gave up unfunded (`block`) and the
/// reservations cancelled before their batch was read; the records of the reservations not fed or given back yet
/// (`reserved`, work admitted ahead of the next admission); the records numbered; the merges after their batches'
/// target step, the steps they slipped in all, and the late merges by the first stage late (`presented`); the steps
/// whose merge held whole batches while every scan-out buffer was in use (`wait_for_output`); the steps whose merge
/// waited for a batch due in them, those whose batch came in the wait, and the time waited (`merge_waited`); the
/// records of the batches merged into the picture no output has taken yet (`to_show`, `shown`).
#[derive(Default)]
pub struct Ledger {
    bound: [AtomicUsize; Owner::ALL.len()],
    charged: [AtomicUsize; Owner::ALL.len()],
    refused: [AtomicU64; Owner::ALL.len()],
    failed: AtomicU64,
    decision: AtomicU64,
    blocked: AtomicU64,
    cancelled: AtomicU64,
    reserved: AtomicU64,
    ids: AtomicU64,
    late: AtomicU64,
    slip: AtomicU64,
    late_by: [AtomicU64; Stage::ALL.len()],
    output_waits: AtomicU64,
    merge_waits: [AtomicU64; 3],
    showing: Mutex<Vec<Arc<Record>>>,
    /// the last target step aimed at, the batches aimed at it and a step's batches then, and the lead of the source
    /// before a target's start, smoothed (`step_for`)
    aimed: AtomicU64,
    in_aimed: AtomicU64,
    per_step: AtomicU64,
    lead: AtomicU64,
}

impl Ledger {
    /// A ledger that admits nothing until the bounds of its owners are declared (`declare`).
    pub fn new() -> Arc<Ledger> {
        Arc::default()
    }

    /// At most `n` allocations of `owner` live at once (the owner's policy). Charges already taken stay.
    pub fn declare(&self, owner: Owner, n: usize) {
        self.bound[owner as usize].store(n, Ordering::Relaxed);
    }

    /// `n` more allocations of `owner` may live at once: an output's scan-out buffers come with it (scanout.rs).
    pub fn widen(&self, owner: Owner, n: usize) {
        self.bound[owner as usize].fetch_add(n, Ordering::Relaxed);
    }

    /// `n` fewer: the output is gone, its charges released.
    pub fn narrow(&self, owner: Owner, n: usize) {
        let _ =
            self.bound[owner as usize].try_update(Ordering::Relaxed, Ordering::Relaxed, |b| Some(b.saturating_sub(n)));
    }

    pub fn bound(&self, owner: Owner) -> usize {
        self.bound[owner as usize].load(Ordering::Relaxed)
    }

    /// The allocations of `owner` charged and not released.
    pub fn charged(&self, owner: Owner) -> usize {
        self.charged[owner as usize].load(Ordering::Acquire)
    }

    /// Charges refused to `owner` for its bound.
    #[cfg(test)]
    pub fn refused(&self, owner: Owner) -> u64 {
        self.refused[owner as usize].load(Ordering::Relaxed)
    }

    /// A charge of `owner` refused without being tried: the admission saw its owner already at its bound (the
    /// Average's Contribution room), counted as `charge` counts a refusal.
    pub fn refuse(&self, owner: Owner) {
        self.refused[owner as usize].fetch_add(1, Ordering::Relaxed);
    }

    /// Releases that failed: their charges stay.
    #[cfg(test)]
    pub fn failed(&self) -> u64 {
        self.failed.load(Ordering::Relaxed)
    }

    /// One allocation of `owner`, charged before it is produced or lent; None (counted) while the owner is at its
    /// bound.
    pub fn charge(self: &Arc<Self>, owner: Owner) -> Option<Charge> {
        let (bound, charged) = (self.bound(owner), &self.charged[owner as usize]);
        match charged.try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < bound).then_some(n + 1)) {
            Ok(_) => Some(Charge { ledger: self.clone(), owner, open: true }),
            Err(_) => {
                self.refused[owner as usize].fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    /// One batch admitted with `granted` records (`ceiling`), funded (`Reservation::fund`): the `Samples` charge its
    /// read-out buffer takes when it is lent (`Home::lend_reserved`) and the `Retained` charge of its newest record;
    /// None (refused, counted) while either owner is at its bound.
    #[cfg(test)]
    pub fn reserve(self: &Arc<Self>, granted: u32) -> Option<Reservation> {
        self.pending(granted).funded()
    }

    /// One batch armed ahead with `granted` records, funded later, before its read (`Reservation::fund`).
    pub fn pending(self: &Arc<Self>, granted: u32) -> Reservation {
        self.reserved.fetch_add(granted as u64, Ordering::Relaxed);
        Reservation {
            granted,
            work: granted,
            record: None,
            charge: None,
            retained: None,
            runs: 0,
            contribution: Vec::new(),
            ledger: self.clone(),
            open: true,
            sealed: false,
        }
    }

    /// The records of the reservations not fed or given back yet: admitted, not with the readers.
    pub fn reserved(&self) -> u64 {
        self.reserved.load(Ordering::Relaxed)
    }

    /// The screen step a batch admitted now is meant for, and how long before that step's start its source is due
    /// (#998, the locked cadence): its own `target` (`ledger::target`), but at least the step after the last one aimed
    /// at once that has the board's `per_step` batches (K, `Ask::per_step`; 1 to `PER_STEP_MAX`), so that each step
    /// is meant for K and the board's fill (planned to end at the source's deadline) reads them at the same places in
    /// it; and the lead of the drawing before the step, `draw_ns`, smoothed by an eighth a batch, so that the place of
    /// the read in its step, and with it the records the ring holds by then, does not follow the scatter of the
    /// backlog; the i-th of K (from 0) (K - 1 - i) K-ths of the step of `period_ns` more, so the K are a K-th of a step
    /// apart and the last ends where one batch a step would. A later one of K joins its step even where its own target
    /// is the step after (late by a step: the step's K shown together a step late, not the first alone); one whose
    /// target is later still starts a step, and the step it leaves short is not shown (`drawpipe::later`). The first
    /// aim takes `draw_ns` as it is; the first after a change of K starts a step. A batch cancelled after its aim keeps
    /// its place: the next one is meant for the step after it once the step has its K. One caller: the admission, on
    /// the acquisition thread.
    pub fn step_for(&self, target: u64, draw_ns: u64, (per_step, period_ns): (u64, u64)) -> (u64, u64) {
        let k = per_step.clamp(1, PER_STEP_MAX);
        let (aimed, n) = (self.aimed.load(Ordering::Relaxed), self.in_aimed.load(Ordering::Relaxed));
        let same = self.per_step.swap(k, Ordering::Relaxed) == k;
        // a step's K stay together: a later one joins a step still short of them when its own target is that step or
        // the next (it is then late by a step, and the step shows its K a step late, not one of them alone)
        let joins = same && n < k && target <= aimed + 1;
        let (step, i) = if joins { (aimed, n) } else { (target.max(aimed + 1), 0) };
        self.aimed.store(step, Ordering::Relaxed);
        self.in_aimed.store(i + 1, Ordering::Relaxed);
        (step, self.lead_after(draw_ns) + (k - 1 - i) * period_ns / k)
    }

    /// The screen step a batch read back to back (`Ask::shares`, the board's `acq.flow`) is meant for, and the lead of
    /// the drawing before it: its own `target`, at least the step aimed at last, so that two batches whose reads end in
    /// one step are shown together and the steps go on as the reads do (batches a little shorter than a step leave no
    /// step without one); never an earlier step than the batch before. A target two steps after the last one aimed at
    /// takes the step between: reads shorter than a step leave none out, so that jump is the scatter of the drawing's
    /// lead, and the step left out would keep its picture; the batch's read is planned a step before its picture
    /// (`HELD_STEPS` of the board), which it still makes. A target further on (after a pause or a STOP) as it is. The
    /// lead as `step_for` keeps it. One caller: the admission, on the acquisition thread.
    pub fn step_shared(&self, target: u64, draw_ns: u64) -> (u64, u64) {
        let aimed = self.aimed.load(Ordering::Relaxed);
        let step = if aimed > 0 && target == aimed + 2 { aimed + 1 } else { target.max(aimed) };
        self.per_step.store(1, Ordering::Relaxed);
        self.aimed.store(step, Ordering::Relaxed);
        self.in_aimed.store(1, Ordering::Relaxed);
        (step, self.lead_after(draw_ns))
    }

    /// The lead of the drawing before a step (`step_for`, `step_shared`) with `draw_ns` of the batch admitted now,
    /// smoothed by an eighth a batch; the first one as it is.
    fn lead_after(&self, draw_ns: u64) -> u64 {
        let lead = match self.lead.load(Ordering::Relaxed) {
            0 => draw_ns,
            l => l - l / 8 + draw_ns / 8,
        };
        self.lead.store(lead.max(1), Ordering::Relaxed);
        lead
    }

    /// The number of the next batch's record (from 1).
    pub fn next_id(&self) -> u64 {
        self.ids.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Drawn maps merged in screen step `step`, `record` the batch they publish (None: none had one;
    /// `Record::published`): one not published yet before one published, then the earliest target step. At the
    /// batch's first publication only, counted late when the step is past it, with the steps it slipped and under the
    /// first stage late; logged with the batch's identity at the 1st, 2nd, 4th, 8th, ... late merge. Behind the
    /// barrier a batch reaches one merge, whole, and each batch of a merge is presented on its own (`Pipe::merge`); a
    /// second publication of the same batch would count nothing.
    pub fn presented(&self, record: Option<&Record>, step: u64) {
        let Some(r) = record else { return };
        if let Some((slip, first)) = r.published(step) {
            let n = self.late.fetch_add(1, Ordering::Relaxed) + 1;
            self.slip.fetch_add(slip, Ordering::Relaxed);
            self.late_by[first as usize].fetch_add(1, Ordering::Relaxed);
            if n.is_power_of_two() {
                let (id, admitted, gen) = (r.id, r.step, r.gen);
                let what = format!("batch {} (admitted in step {}, view {})", id, admitted, gen);
                let waits = self.output_waits.load(Ordering::Relaxed);
                let so_far = format!("{} late so far, {} step(s) held for the output", n, waits);
                eprintln!("oos-ui: {} merged {} step(s) late, first {:?}: {}", what, slip, first, so_far);
            }
        }
    }

    /// A step's merge held its whole batches for the output (`output_full`): they wait in the mailbox, and one merged
    /// after its target counts late (the maintainer's decision for step 3c: a due batch waiting for output capacity is
    /// Late), its first stage late the merge; this count is the sub-reason. `records`: the records of the batches held
    /// (`Acc::records`), retained in the set for the screen until a merge takes it (at most `drawpipe::OUTPUT_HOLD`
    /// steps, and `drawpipe::HELD_BATCHES` batches whatever the caller). Logged, with the records waiting and the late
    /// merges so far, at the 1st, 2nd, 4th, 8th, ... held step, so a unit's log tells a wait for the output apart from
    /// late drawing (a late merge's line names the steps held for the output so far).
    pub fn wait_for_output(&self, records: usize) {
        let n = self.output_waits.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            let late = self.late.load(Ordering::Relaxed);
            let what = format!("{} step(s) so far, {} record(s) waiting, {} late merge(s)", n, records, late);
            eprintln!("oos-ui: merge held for the output: {}", what);
        }
    }

    /// A step's merge waited `ns` for a batch due in it (`Pipe::await_due`); `whole`: a batch came in the wait. Logged
    /// at the 1st, 2nd, 4th, ... with the share that came and the mean wait, so a unit's log tells the waits that pay
    /// from those that only delay the picture.
    pub fn merge_waited(&self, whole: bool, ns: u64) {
        let [n, came, total] = &self.merge_waits;
        let n = n.fetch_add(1, Ordering::Relaxed) + 1;
        let came = came.fetch_add(whole as u64, Ordering::Relaxed) + whole as u64;
        let total = total.fetch_add(ns, Ordering::Relaxed) + ns;
        if n.is_power_of_two() {
            let ms = total as f64 / n as f64 / 1e6;
            eprintln!(
                "oos-ui: merge waited for a due batch: {} step(s), {} came in the wait, {:.2} ms a wait",
                n, came, ms
            );
        }
    }

    /// The steps whose merge waited for a batch due in them, and those whose batch came in the wait.
    #[cfg(test)]
    pub fn merge_waits(&self) -> (u64, u64) {
        let [n, came, _] = &self.merge_waits;
        (n.load(Ordering::Relaxed), came.load(Ordering::Relaxed))
    }

    /// The batches of a merge, in the picture the outputs take next: an output taking it (`shown`) stamps their
    /// `Output` stage. Only while an output declared scan-out buffers (none on a host without a display, and in tests
    /// without one); at most `SHOWING` records wait, the oldest beyond go unstamped (no output took a picture for that
    /// many batches).
    pub fn to_show(&self, records: &[Arc<Record>]) {
        if self.bound(Owner::Presentation) == 0 || records.is_empty() {
            return;
        }
        let mut s = self.showing.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.extend(records.iter().cloned());
        let over = s.len().saturating_sub(SHOWING);
        s.drain(..over);
    }

    /// An output took the picture (its scan-out buffer charged for it, `Presentation`): the batches merged into it are
    /// shown, their `Output` stage complete (draw-pipeline plan, step 3c), each once.
    pub fn shown(&self) {
        let records = std::mem::take(&mut *self.showing.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        records.iter().for_each(|r| r.done(Stage::Output));
    }

    /// Steps whose merge held its batches for the output.
    #[cfg(test)]
    pub fn output_waits(&self) -> u64 {
        self.output_waits.load(Ordering::Relaxed)
    }

    /// Merges after their target step, and the steps they slipped in all.
    #[cfg(test)]
    pub fn lateness(&self) -> (u64, u64) {
        (self.late.load(Ordering::Relaxed), self.slip.load(Ordering::Relaxed))
    }

    /// Late merges by the first stage late, in the order of `Stage::ALL`.
    #[cfg(test)]
    pub fn late_by(&self) -> [u64; Stage::ALL.len()] {
        std::array::from_fn(|i| self.late_by[i].load(Ordering::Relaxed))
    }

    /// The latest admission: the board's `cap` and the records granted, 0 when declined.
    pub fn decide(&self, cap: u32, granted: u32) {
        self.decision.store((cap as u64) << 32 | granted as u64, Ordering::Relaxed);
    }

    /// The board gave up an arm opportunity: the batch it would have armed found no funded admission.
    pub fn block(&self) {
        self.blocked.fetch_add(1, Ordering::Relaxed);
    }

    /// The latest admission (cap, granted).
    #[cfg(test)]
    pub fn decision(&self) -> (u32, u32) {
        let d = self.decision.load(Ordering::Relaxed);
        ((d >> 32) as u32, d as u32)
    }

    /// Arm opportunities given up unfunded, and reservations cancelled before their batch was read.
    #[cfg(test)]
    pub fn admissions(&self) -> (u64, u64) {
        (self.blocked.load(Ordering::Relaxed), self.cancelled.load(Ordering::Relaxed))
    }

    /// The proof that a stopped run is torn down: no owner that `blocks_start` holds a charge. Else the first that
    /// does, with how many.
    pub fn teardown(&self) -> Result<(), (Owner, usize)> {
        match Owner::ALL.into_iter().filter(|o| o.blocks_start()).map(|o| (o, self.charged(o))).find(|c| c.1 > 0) {
            Some(held) => Err(held),
            None => Ok(()),
        }
    }
}

/// One charged allocation. It is given back by `release` only; dropped without it (or by `fail`), it stays charged:
/// a release that failed, counted in `Ledger::failed`.
#[must_use = "a charge is released explicitly; dropped, it stays charged"]
pub struct Charge {
    ledger: Arc<Ledger>,
    owner: Owner,
    open: bool,
}

impl Charge {
    /// The allocation is back where it is reused and nobody reads it any more.
    pub fn release(mut self) {
        self.open = false;
        self.ledger.charged[self.owner as usize].fetch_sub(1, Ordering::Release);
    }

    /// The allocation could not be given back: its charge stays.
    pub fn fail(self) {}
}

/// The share of a screen step one batch's drawing may fill (`ceiling`, numerator and denominator). A batch takes time
/// besides the drawing its records' cost measures (its fill and read, the barrier's tail), and while batches come
/// further apart than the steps, every step the batches fall behind keeps its picture (Late) however long the merge
/// waits: a step can show only the batches there are. On the unit (DHO924S, 2026-12-08, 4 ch 1 us, the merge waiting
/// for a due batch) 5.3 % of the steps kept their picture and a wait took 1.5 to 1.9 ms: batches about 1.7 ms (5.5 %)
/// further apart than the 30.8 ms steps. An eighth of the step holds that time with its scatter. Where the workers
/// limit the records a second they draw as many as before, in a seventh more batches a second.
pub const STEP_SHARE: (u64, u64) = (7, 8);

/// The share of a screen step a locked batch's drawing may fill (`ceiling`): one aimed at a step of its own
/// (`Ledger::step_for`, the source's deadline worked back by its drawing; #998). Its fill and read do not come between
/// its drawing and the next batch's: the board reads the next one at its slot while the workers draw this one, so the
/// way besides the drawing that `STEP_SHARE` leaves room for is not in the workers' step. With seven eighths, one
/// batch a step drew seven eighths of what the workers can: Dots On at the reference view 26 records a step (844 a
/// second on the DHO924S, 2026-12-08), where the read allows 28.
pub const LOCKED_SHARE: (u64, u64) = (1, 1);

/// Most batches a locked step takes (`Ask::per_step`; the board's `ReadCost::split` asks for at most as many).
pub const PER_STEP_MAX: u64 = 3;

/// The share of a step for each of a locked step's `per_step` batches (`Ask::per_step`): `LOCKED_SHARE` split K ways.
pub fn locked_share(per_step: u32) -> (u64, u64) {
    (LOCKED_SHARE.0, LOCKED_SHARE.1 * (per_step as u64).clamp(1, PER_STEP_MAX))
}

/// The way besides the drawing in a step of `period_ns` (ns): what `STEP_SHARE` leaves of it, which a locked batch's
/// grant no longer holds (`LOCKED_SHARE`). The board's read of a batch is due that much before its source's deadline
/// (`Reserved::source_left_ns`): the deadline is the step's start less the drawing (`Record::deadlines`), and the
/// intake it does not plan, with the drawing's scatter, comes between. Without it a batch drawn in a whole step reached
/// its step late every other time (`board::dho::hw::cadence_tests`).
pub fn way_ns(period_ns: u64) -> u64 {
    period_ns - period_ns * STEP_SHARE.0 / STEP_SHARE.1
}

/// The records one batch may arm (draw-pipeline plan, step 3b): what `workers` draw in the share `step_share` of a
/// screen step (`STEP_SHARE`, seven eighths; `LOCKED_SHARE` for a batch aimed at a step of its own) of `period_ns`, and
/// the acquisition thread in what of its `help_ns` in the step the read of the records granted leaves, at `read_ns` a
/// record (a locked batch's: `Ask::help_ns`, the board's read of one record), at `cost_ns` a record, less the
/// `unclaimed` records already fed to them, within the board's `cap`. None, the worker route declined, when `cap` is
/// zero or the ceiling is below the board's legal minimum `floor` (at most `cap`). An idle pipe (nothing unclaimed)
/// admits that minimum even when one step's capacity is less: indivisible work that finishes in a later step (ADR 0088
/// decision 3), else a view whose cost is above it would never be armed and never measured again. Without a cost (no
/// comparable sample: a new view of another kind, nothing measured yet) the legal minimum, whatever the backlog: the
/// first grant of a view is conservative (ADR 0088 decision 4), and its drawing measures the view.
pub fn ceiling(
    (step_share, help_ns, read_ns): ((u64, u64), u64, u64),
    cap: u32,
    floor: u32,
    workers: usize,
    period_ns: u64,
    cost_ns: Option<u64>,
    unclaimed: u64,
) -> Option<u32> {
    let Some(c) = cost_ns else { return (cap > 0).then_some(floor.min(cap)) };
    let share = period_ns.saturating_mul(step_share.0) / step_share.1.max(1);
    let drawn = workers.max(1) as u64 * share;
    // the thread draws in what the read of the records leaves of its time: n c = drawn + help - n read
    let capacity = (drawn / c.max(1)).max(drawn.saturating_add(help_ns) / c.saturating_add(read_ns).max(1));
    let ceiling = capacity.min(cap as u64).saturating_sub(unclaimed) as u32;
    let floor = floor.min(cap);
    if cap == 0 || (ceiling < floor && unclaimed > 0) {
        return None;
    }
    Some(ceiling.max(floor))
}

/// Records of merged batches waiting for an output to take their picture (`Ledger::to_show`): more than the batches of
/// a few steps.
const SHOWING: usize = 64;

/// Whether every scan-out buffer the outputs declared is in use (`Owner::Presentation` at its bound, scanout.rs): no
/// output can take a new picture now, and the picture held is what it shows. False while no output declared any.
pub fn output_full(ledger: &Ledger) -> bool {
    let bound = ledger.bound(Owner::Presentation);
    bound > 0 && ledger.charged(Owner::Presentation) >= bound
}

/// The screen step a batch is meant for (draw-pipeline plan, step 3b, original target): of the steps after the current
/// one (`at.step`, the next beginning at `at.next_ns`, one `at.period_ns` apart), the earliest whose start can accept
/// all its work before the merge, done `pre_ns` after `now_ns`. Step S+1+k begins at D+kP; work done after that start
/// waits for the next one, spare time after it cannot repair a missed start. None without a published step clock.
/// The merge and the output are assumed to fit their step: the output is owned (scanout.rs), its service joins this
/// in a later step (draw-pipeline plan, step 3b, presentation owner).
pub fn target(at: Snapshot, now_ns: u64, pre_ns: u64) -> Option<u64> {
    if at.next_ns == 0 || at.period_ns == 0 {
        return None;
    }
    let k = now_ns.saturating_add(pre_ns).saturating_sub(at.next_ns).div_ceil(at.period_ns);
    Some(at.step + 1 + k)
}

/// One batch admitted (`Ledger::reserve`, `Ledger::pending`): the records granted, its record (`Record`: the screen
/// step it was admitted in, the one it is meant for, the stages' deadlines, frozen from then on), and, once funded, the
/// `Samples` charge its read-out buffer takes when it is lent. Dropped before its batch is read, it is cancelled: a
/// charge goes back, and the cancellation is counted; read and not lent, it goes back unused (`unused`). Its records
/// count in `Ledger::reserved` until they are delivered (`seal`: the places no record filled), lent, given back or
/// dropped.
pub struct Reservation {
    granted: u32,
    /// its records still in `Ledger::reserved`
    work: u32,
    record: Option<Arc<Record>>,
    charge: Option<Charge>,
    /// the `Retained` charge of its newest record, for the queue to the screen (`take_retained`)
    retained: Option<Charge>,
    /// the `Contribution` charges its drawing needs before it may be read (`needs`), and those taken (`take_runs`)
    runs: u32,
    contribution: Vec<Charge>,
    ledger: Arc<Ledger>,
    /// not read yet: dropped, a cancellation
    open: bool,
    /// its delivery sealed (`seal`)
    sealed: bool,
}

impl Reservation {
    pub fn granted(&self) -> u32 {
        self.granted
    }

    /// Funded now (`fund`), or None: refused, never admitted, so no cancellation.
    pub fn funded(mut self) -> Option<Reservation> {
        self.open = self.fund();
        self.open.then_some(self)
    }

    /// Its drawing needs `runs` `Contribution` charges (the software Average's runs, one per `AVG_CLAIM` records),
    /// taken when it is funded.
    pub fn needs(mut self, runs: u32) -> Reservation {
        self.runs = runs;
        self
    }

    /// With its batch's record, frozen at admission.
    pub fn aim(mut self, record: Record) -> Reservation {
        self.record = Some(Arc::new(record));
        self
    }

    /// Its batch's record.
    pub fn record(&self) -> Option<&Arc<Record>> {
        self.record.as_ref()
    }

    /// The step it was admitted in, and the one its batch is meant for ((0, None) without a record).
    #[cfg(test)]
    pub fn steps(&self) -> (u64, Option<u64>) {
        self.record.as_ref().map_or((0, None), |r| (r.step, r.target))
    }

    /// Its batch delivered `delivered` of its granted records (draw-pipeline plan, step 3b, reservation and delivery),
    /// sealed once: the places no record filled leave `Ledger::reserved` now, with no exclusion; the records delivered
    /// stay reserved until they are lent or given back. The record keeps what was granted and what was delivered.
    pub fn seal(&mut self, delivered: u32) {
        if std::mem::replace(&mut self.sealed, true) {
            return;
        }
        let unused = self.work.saturating_sub(delivered);
        self.work -= unused;
        self.ledger.reserved.fetch_sub(unused as u64, Ordering::Relaxed);
        if let Some(r) = &self.record {
            r.sealed(self.granted, delivered);
        }
    }

    /// Its records leave `Ledger::reserved` (once).
    fn settle(&mut self) {
        let n = std::mem::take(&mut self.work) as u64;
        self.ledger.reserved.fetch_sub(n, Ordering::Relaxed);
    }

    /// Funded (draw-pipeline plan, step 3b: the whole path's storage before arm): its `Samples` charge (the buffer
    /// lent to the readers), the `Retained` charge of its newest record (the queue to the screen) and the
    /// `Contribution` charges its drawing needs (`needs`), all taken now, or none of what this call would take: false
    /// (refused, counted per owner) while one of them is at its bound. What it took before stays.
    pub fn fund(&mut self) -> bool {
        let samples = if self.charge.is_none() { self.ledger.charge(Owner::Samples) } else { None };
        let retained = if self.retained.is_none() { self.ledger.charge(Owner::Retained) } else { None };
        let missing = (self.runs as usize).saturating_sub(self.contribution.len());
        let mut runs = Vec::with_capacity(missing);
        while runs.len() < missing {
            let Some(c) = self.ledger.charge(Owner::Contribution) else { break };
            runs.push(c);
        }
        let whole = (self.charge.is_some() || samples.is_some())
            && (self.retained.is_some() || retained.is_some())
            && runs.len() == missing;
        if !whole {
            samples.into_iter().chain(retained).chain(runs).for_each(Charge::release);
            return false;
        }
        self.charge = self.charge.take().or(samples);
        self.retained = self.retained.take().or(retained);
        self.contribution.extend(runs);
        true
    }

    /// The `Retained` charge of its batch's newest record, for the queue to the screen (`board::Kept`).
    pub fn take_retained(&mut self) -> Option<Charge> {
        self.retained.take()
    }

    /// The `Contribution` charges of its batch's drawing, for its drawers (`Batch::runs`).
    pub fn take_runs(&mut self) -> Vec<Charge> {
        std::mem::take(&mut self.contribution)
    }

    /// Every charge it still holds goes back.
    fn release(&mut self) {
        let (samples, retained) = (self.charge.take(), self.retained.take());
        samples.into_iter().chain(retained).chain(self.contribution.drain(..)).for_each(Charge::release);
    }

    /// Its batch was read and is not lent: the charges go back, no cancellation.
    pub fn unused(mut self) {
        self.open = false;
        self.settle();
        self.release();
    }

    /// The charge, for the lent buffer of its batch (`Home::lend_reserved`); what else it holds goes back.
    fn into_charge(mut self) -> Option<Charge> {
        self.open = false;
        self.settle();
        let charge = self.charge.take();
        self.release();
        charge
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.settle();
        self.release();
        if self.open {
            self.ledger.cancelled.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// The board's view of a reservation (`board::pipe::Reservation`).
impl crate::board::pipe::Reserved for Reservation {
    fn fund(&mut self) -> bool {
        Reservation::fund(self)
    }
    fn unused(self: Box<Self>) {
        Reservation::unused(*self)
    }
    fn read(&mut self) {
        if let Some(r) = &self.record {
            r.done(Stage::Source);
        }
    }
    fn seal(&mut self, delivered: u32) {
        Reservation::seal(self, delivered)
    }
    fn source_left_ns(&self) -> Option<u64> {
        let way = way_ns(crate::pacing::period_ns());
        self.record.as_ref().and_then(|r| r.left_ns(Stage::Source)).map(|left| left.saturating_sub(way))
    }
    fn retained(&mut self) -> Option<Box<dyn crate::board::pipe::Held>> {
        self.take_retained().map(|c| Box::new(c) as Box<dyn crate::board::pipe::Held>)
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
        self
    }
}

/// The board's view of a charge (`board::pipe::Held`): a retained record gives it back when it leaves.
impl crate::board::pipe::Held for Charge {
    fn release(self: Box<Self>) {
        Charge::release(*self)
    }
}

/// The `Presentation` owner of a ledger, as the outputs charge their scan-out buffers in it (scanout.rs).
pub struct Presentation(pub Arc<Ledger>);

impl crate::scanout::Charges for Presentation {
    fn widen(&self, n: usize) {
        self.0.widen(Owner::Presentation, n);
    }
    fn narrow(&self, n: usize) {
        self.0.narrow(Owner::Presentation, n);
    }
    /// A buffer charged for the picture an output makes now: the batches merged into it are shown (`Ledger::shown`).
    fn charge(&self) -> Option<Box<dyn crate::scanout::Held>> {
        let c = self.0.charge(Owner::Presentation)?;
        self.0.shown();
        Some(Box::new(c))
    }
    fn refuse(&self) {
        self.0.refuse(Owner::Presentation);
    }
}

impl crate::scanout::Held for Charge {
    fn release(self: Box<Self>) {
        Charge::release(*self);
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if self.open {
            self.ledger.failed.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Tests: a step injected into the hand-over (`Home::on_back`), given the ledger.
#[cfg(test)]
pub type Step = dyn Fn(&Ledger) + Send + Sync;

/// Where lent allocations come back to their owner, in the ledger they are charged in. Their hand-over from the
/// readers' charge to the owner's and the owner's `take` hold one lock, so the owner can never take an allocation that
/// is still charged to its readers, and never finds the readers' charge gone without the allocation there.
pub struct Home<T> {
    ledger: Arc<Ledger>,
    items: Mutex<VecDeque<(T, Charge)>>,
    /// tests: a step injected where a returned allocation has just become takeable (`back`)
    #[cfg(test)]
    pub on_back: std::sync::OnceLock<Box<Step>>,
}

impl<T> Home<T> {
    pub fn new(ledger: Arc<Ledger>) -> Arc<Home<T>> {
        Arc::new(Home {
            ledger,
            items: Mutex::default(),
            #[cfg(test)]
            on_back: Default::default(),
        })
    }

    pub fn ledger(&self) -> &Arc<Ledger> {
        &self.ledger
    }

    fn items(&self) -> std::sync::MutexGuard<'_, VecDeque<(T, Charge)>> {
        self.items.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `item` lent to readers, charged to `Samples` before any can read it; back with it when `Samples` is at its
    /// bound.
    #[cfg(test)]
    pub fn lend(self: &Arc<Self>, item: T) -> Result<Lent<T>, T> {
        self.lend_reserved(item, None)
    }

    /// `item` lent to readers with the `Samples` charge of its batch's reservation, taken before the arm; without one,
    /// charged now, and back with it when `Samples` is at its bound.
    pub fn lend_reserved(self: &Arc<Self>, item: T, reserved: Option<Reservation>) -> Result<Lent<T>, T> {
        match reserved.and_then(Reservation::into_charge).or_else(|| self.ledger.charge(Owner::Samples)) {
            Some(charge) => Ok(Lent { item: Some(item), charge: Some(charge), home: Arc::downgrade(self) }),
            None => Err(item),
        }
    }

    /// `item` (no reader has it) home for its owner, charged to `Transport`; false (it is dropped) when `Transport`
    /// is at its bound.
    pub fn put(&self, item: T) -> bool {
        let Some(charge) = self.ledger.charge(Owner::Transport) else { return false };
        self.items().push_back((item, charge));
        true
    }

    /// `item` back from its last reader, under the lock `take` holds: charged to `Transport` first, then its
    /// readers' charge released; when `Transport` is at its bound it keeps its readers' charge until it is taken.
    fn back(&self, item: T, lent: Charge) {
        let mut items = self.items();
        let charge = match self.ledger.charge(Owner::Transport) {
            Some(owner) => {
                lent.release();
                owner
            }
            None => lent,
        };
        items.push_back((item, charge));
        #[cfg(test)]
        if let Some(step) = self.on_back.get() {
            step(&self.ledger);
        }
    }

    /// The oldest allocation back, to its owner for the next production: its charge released.
    pub fn take(&self) -> Option<T> {
        let (item, charge) = self.items().pop_front()?;
        charge.release();
        Some(item)
    }
}

/// An allocation lent to its readers (`Home::lend`), each of which holds the `Lent` in an `Arc`: when the last one
/// lets it go it goes back to its owner (`Home::back`). When its `Home` is gone it cannot, and its readers' charge
/// stays.
pub struct Lent<T> {
    item: Option<T>,
    charge: Option<Charge>,
    home: Weak<Home<T>>,
}

impl<T> Lent<T> {
    pub fn get(&self) -> &T {
        self.item.as_ref().expect("a lent allocation is there until it goes back")
    }
}

impl<T> Drop for Lent<T> {
    fn drop(&mut self) {
        let (Some(item), Some(lent)) = (self.item.take(), self.charge.take()) else { return };
        match self.home.upgrade() {
            Some(home) => home.back(item, lent),
            // nowhere to go: the allocation is not proven back with its owner, its readers' charge stays
            None => lent.fail(),
        }
    }
}
