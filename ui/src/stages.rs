// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The stage clocks of the pipeline (ADR 0088, decisions 7 and 11): per stage the wall time, kept as a tail, so a
//! stage that is fast on average but slow now and then shows in its 99th percentile. A stage is timed once per unit
//! of work (a step of the screen, a batch read), never per frame or sample. The frame loop on the scope times its parts
//! (`Device::frame` and `Device::show_finished_frame` in main.rs), the acquisition thread each batch it reads and takes
//! in (`Loop::batch_pass`), with the batch's payload (`Payload`), into one set of `Clocks`; the workers and the helper
//! join with the later steps of the migration (docs/draw-pipeline-plan.md). `:SYSTem:PIPeline:STAGes?` reads them.
//! Per step, what its picture shows (new, kept late, kept without a batch, blank) and the latency of the drawn
//! batches, and the records of the new pictures under minimum persistence, all of them and those on time (`on_time`):
//! `Pictures`, read by `:SYSTem:PIPeline:PICTures?`.
//!
//! Next to the wall time each stage gets its CPU time: the thread's CPU clock (`CLOCK_THREAD_CPUTIME_ID`), read at
//! the same marks. The kernel brings that clock up to date when it is read, so a difference of two readings holds only
//! the time the thread ran between them; the run time in `/proc/thread-self/schedstat` moves only at a tick or a switch
//! and would hand time of one stage to the next. A stage's marks are taken on one thread.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

/// Buckets of a tail: four for each power of two of nanoseconds, so a percentile is known to within a quarter.
const BUCKETS: usize = 256;

/// A distribution of times in nanoseconds, added to from any thread.
pub struct Tail {
    n: [AtomicU64; BUCKETS],
}

impl Tail {
    pub const fn new() -> Tail {
        Tail { n: [const { AtomicU64::new(0) }; BUCKETS] }
    }

    pub fn add(&self, ns: u64) {
        self.n[bucket(ns)].fetch_add(1, Ordering::Relaxed);
    }

    pub fn count(&self) -> u64 {
        self.n.iter().map(|b| b.load(Ordering::Relaxed)).sum()
    }

    /// The time below which the share `q` of the times lie, as the top of its bucket (so never below the true
    /// percentile, and at most a quarter above it); None while the tail is empty.
    pub fn quantile(&self, q: f64) -> Option<u64> {
        let counts: Vec<u64> = self.n.iter().map(|b| b.load(Ordering::Relaxed)).collect();
        let total: u64 = counts.iter().sum();
        if total == 0 {
            return None;
        }
        // the rank of the percentile, 1..=total
        let rank = ((q * total as f64).ceil() as u64).clamp(1, total);
        let mut seen = 0;
        for (i, c) in counts.iter().enumerate() {
            seen += c;
            if seen >= rank {
                return Some(top(i));
            }
        }
        Some(top(BUCKETS - 1))
    }
}

impl Default for Tail {
    fn default() -> Tail {
        Tail::new()
    }
}

/// The bucket of `ns`: 0..3 hold 0..3 ns, then four a power of two, by the two bits below the highest one.
fn bucket(ns: u64) -> usize {
    if ns < 4 {
        return ns as usize;
    }
    let e = 63 - ns.leading_zeros() as usize;
    4 * (e - 1) + ((ns >> (e - 2)) & 3) as usize
}

/// The largest time of bucket `i` (the last ones end at `u64::MAX`).
fn top(i: usize) -> u64 {
    if i < 4 {
        return i as u64;
    }
    let (e, m) = (i / 4 + 1, (i % 4) as u128);
    let top = ((5 + m) << (e - 2)) - 1;
    top.min(u64::MAX as u128) as u64
}

/// The stages that are timed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// the frame loop's step of the screen (`Ui::step`): records, drawing, measurements, panes
    Step,
    /// the picture: drawn on the CPU; or with the GPU, the last frame taken back and flipped when it was still
    /// waiting, and the new one handed to the helper
    Render,
    /// the CPU's picture put on the panel, and the monitor's picture
    Present,
    /// on the panel's vblank clock with the GPU: the helper's finished frame taken back and flipped to the panel and
    /// the monitor, between two steps
    Show,
    /// on the acquisition thread, a batch read: from the call that arms the batch (or, armed ahead, waits for it) to
    /// its bytes in the read buffer; the wait for the trigger and the ring's fill are in its wall time, the frames this
    /// thread draws for the deposit workers meanwhile in its CPU time. Only reads that delivered a batch
    Read,
    /// on the acquisition thread, a batch's intake after its read: the LA and raw reads of its record, the units'
    /// readings, arming ahead, decoding, and its frames handed to the deposit workers and queued to the screen
    Intake,
}

impl Stage {
    pub const ALL: [Stage; 6] = [Stage::Step, Stage::Render, Stage::Present, Stage::Show, Stage::Read, Stage::Intake];

    /// The name in the remote answer.
    pub fn name(self) -> &'static str {
        match self {
            Stage::Step => "STEP",
            Stage::Render => "REND",
            Stage::Present => "PRES",
            Stage::Show => "SHOW",
            Stage::Read => "READ",
            Stage::Intake => "INTK",
        }
    }
}

/// One set of stage clocks: per stage the wall-time and CPU-time tails, and the payload of the batch reads. The
/// program keeps one (`clocks`); a test gives the code it runs its own, so no test reads what another one adds.
pub struct Clocks {
    wall: [Tail; Stage::ALL.len()],
    cpu: [Tail; Stage::ALL.len()],
    payload: Payload,
}

impl Clocks {
    pub const fn new() -> Clocks {
        Clocks {
            wall: [const { Tail::new() }; Stage::ALL.len()],
            cpu: [const { Tail::new() }; Stage::ALL.len()],
            payload: Payload::new(),
        }
    }

    /// The wall-time tail of stage `s`.
    pub fn wall(&self, s: Stage) -> &Tail {
        &self.wall[s as usize]
    }

    /// The CPU-time tail of stage `s`: the time its thread ran.
    pub fn cpu(&self, s: Stage) -> &Tail {
        &self.cpu[s as usize]
    }

    /// The payload of the batch reads.
    pub fn payload(&self) -> &Payload {
        &self.payload
    }

    /// Per stage `<name>,<count>,<p50>,<p99>,<cpu p50>,<cpu p99>`, its wall and CPU time in seconds, the stages in the
    /// order of `Stage::ALL` and separated by `;`, then the payload, `PAYL,<reads>,<frames>,<bytes>`.
    pub fn answer(&self) -> String {
        Stage::ALL
            .iter()
            .map(|&st| {
                let (w, c) = (self.wall(st), self.cpu(st));
                format!(
                    "{},{},{},{},{},{}",
                    st.name(),
                    w.count(),
                    secs(w, 0.5),
                    secs(w, 0.99),
                    secs(c, 0.5),
                    secs(c, 0.99)
                )
            })
            .chain([self.payload.answer()])
            .collect::<Vec<_>>()
            .join(";")
    }
}

impl Default for Clocks {
    fn default() -> Clocks {
        Clocks::new()
    }
}

/// The program's stage clocks since the start: the frame loop's and the acquisition thread's.
pub fn clocks() -> &'static Clocks {
    static C: Clocks = Clocks::new();
    &C
}

/// The CPU time this thread has run, in nanoseconds; None when the system has no such clock.
fn thread_cpu_ns() -> Option<u64> {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `ts` is a valid, writable timespec for the call, and the clock id is libc's constant (ADR 0086)
    let r = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    (r == 0).then(|| ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64)
}

/// A point in time and in the thread's CPU time, from which the next stage is timed (`lap`) on the same thread.
pub struct Mark(Instant, Option<u64>);

impl Mark {
    pub fn now() -> Mark {
        Mark(Instant::now(), thread_cpu_ns())
    }

    /// The stage that ran since this mark ends now: its wall and CPU time go into its tails of the program's clocks,
    /// and the mark moves on.
    pub fn lap(&mut self, s: Stage) {
        self.lap_in(s, clocks());
    }

    /// `lap` into the clocks `c`.
    pub fn lap_in(&mut self, s: Stage, c: &Clocks) {
        let next = Mark::now();
        c.wall(s).add(next.0.duration_since(self.0).as_nanos() as u64);
        if let (Some(a), Some(b)) = (self.1, next.1) {
            c.cpu(s).add(b.saturating_sub(a));
        }
        *self = next;
    }
}

/// The payload of the batch reads (ADR 0088 decision 7): reads that delivered a batch, their frames and their bytes,
/// added once per read. Over an interval they give the read cadence (reads per second), the frames per read and the
/// payload served (bytes per second and per read). The three move together under one lock, so an answer holds whole
/// reads; the lock is taken once per batch read and once per answer.
pub struct Payload(Mutex<[u64; 3]>);

impl Payload {
    pub const fn new() -> Payload {
        Payload(Mutex::new([0; 3]))
    }

    /// One batch read of `frames` frames in `bytes` bytes.
    pub fn add(&self, frames: u64, bytes: u64) {
        let mut n = self.0.lock().unwrap_or_else(|e| e.into_inner());
        n[0] += 1;
        n[1] += frames;
        n[2] += bytes;
    }

    /// Reads, frames and bytes, of the same reads.
    fn read(&self) -> [u64; 3] {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `PAYL,<reads>,<frames>,<bytes>`.
    fn answer(&self) -> String {
        let [reads, frames, bytes] = self.read();
        format!("PAYL,{},{},{}", reads, frames, bytes)
    }
}

impl Default for Payload {
    fn default() -> Payload {
        Payload::new()
    }
}

/// The answer of `:SYSTem:PIPeline:STAGes?`: the program's clocks (`Clocks::answer`). A percentile of a stage nothing
/// timed yet is 9.9E37.
pub fn answer() -> String {
    clocks().answer()
}

/// Percentile `q` of tail `t` in seconds for a remote answer; 9.9E37 while the tail is empty.
fn secs(t: &Tail, q: f64) -> String {
    t.quantile(q).map_or("9.9E37".to_string(), |ns| format!("{:.3E}", ns as f64 * 1e-9))
}

/// What the picture of one step of the screen (`Ui::step`) shows (ADR 0088 decision 7). Every step is one of them;
/// the two kinds of kept picture are disjoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picture {
    /// at least one newly acquired frame was drawn into the picture (not one STOP reads again or one only folded into
    /// the software Average)
    New,
    /// kept, late: no new frame drawn, while the deposit workers held a batch, fed before the step's merge, that they
    /// had not drawn and handed on yet; or while newly acquired frames were only folded into the software Average and
    /// wait for the next record to show
    Late,
    /// kept, no batch: no new frame and none waiting to be drawn; so is every step while stopped, and one whose
    /// records the zone or protocol trigger refused
    NoBatch,
    /// blank: no new frame and no waveform to show: no channel and no logic analyser on, or no record held (the
    /// start, after Clear)
    Blank,
    /// a step of a recording session (Offline waveforms, SIM, take-over): its player does not say whether it drew
    Unknown,
}

impl Picture {
    pub const ALL: [Picture; 5] = [Picture::New, Picture::Late, Picture::NoBatch, Picture::Blank, Picture::Unknown];

    /// The picture of a step: `session` a recording session's; `fresh` a newly acquired frame drawn; `shows` a
    /// waveform to show (a channel or the logic analyser on, and a record held); `late` the workers held a batch at
    /// the merge.
    pub fn of(session: bool, fresh: bool, shows: bool, late: bool) -> Picture {
        match () {
            _ if session => Picture::Unknown,
            _ if fresh => Picture::New,
            _ if !shows => Picture::Blank,
            _ if late => Picture::Late,
            _ => Picture::NoBatch,
        }
    }
}

/// The pictures of the steps by kind, and the latency of the frames the deposit workers drew: from the batch handed
/// to them (right after it is counted acquired) to the step that merges it into the picture, for the oldest batch of
/// each merge.
pub struct Pictures {
    n: [AtomicU64; Picture::ALL.len()],
    latency: Tail,
    records: Mutex<Records>,
}

/// New pictures whose records the median and the extremes are of: the last 256, about eight seconds of steps.
const RECENT: usize = 256;

/// The records of the new pictures under minimum persistence: their number, sum and sum of squares since the start
/// (two answers some time apart give the mean and the spread of the pictures between them), the same of those on time
/// (`on_time`), and the last `RECENT`.
struct Records {
    n: u64,
    sum: u64,
    squares: u64,
    on_time: [u64; 3],
    recent: [u32; RECENT],
}

impl Pictures {
    pub const fn new() -> Pictures {
        let records = Mutex::new(Records { n: 0, sum: 0, squares: 0, on_time: [0; 3], recent: [0; RECENT] });
        Pictures { n: [const { AtomicU64::new(0) }; Picture::ALL.len()], latency: Tail::new(), records }
    }

    /// A new picture under minimum persistence held `n` records (None: the step showed none), `on_time` whether its
    /// step's merge took no batch after the step the batch was meant for (`on_time`).
    pub fn records(&self, n: Option<u32>, on_time: bool) {
        let Some(n) = n else { return };
        let mut r = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let i = (r.n % RECENT as u64) as usize;
        r.recent[i] = n;
        r.n += 1;
        let (sum, square) = (n as u64, n as u64 * n as u64);
        r.sum = r.sum.saturating_add(sum);
        r.squares = r.squares.saturating_add(square);
        if on_time {
            for (x, y) in r.on_time.iter_mut().zip([1, sum, square]) {
                *x = x.saturating_add(y);
            }
        }
    }

    /// One step's picture `p`, with the latency of its oldest merged batch in nanoseconds where it has one.
    pub fn add(&self, p: Picture, latency_ns: Option<u64>) {
        self.n[p as usize].fetch_add(1, Ordering::Relaxed);
        if let Some(ns) = latency_ns {
            self.latency.add(ns);
        }
    }

    /// The late pictures so far and those of every step that had a waveform to show (new, late, no batch): their share
    /// is what the gate counts late (the board's trial of the lock, `board::dho::hw::plan::ReadCost::trial_read`).
    pub fn late_of(&self) -> (u64, u64) {
        let n = |p: Picture| self.n[p as usize].load(Ordering::Relaxed);
        (n(Picture::Late), n(Picture::New) + n(Picture::Late) + n(Picture::NoBatch))
    }

    /// `<new>,<late>,<no batch>,<blank>,<unknown>,<latency count>,<latency p50>,<latency p99>`, times in seconds, then
    /// `<pictures>,<records>,<records squared>,<min>,<median>,<max>,<held short>`: the new pictures under minimum
    /// persistence, the sums of their records, the extremes and the median of the last `RECENT` (0 without one; of an
    /// even number the upper of the two middle ones), and the steps that held a set short of a floor of records,
    /// always 0: no step holds one; then `<on-time pictures>,<on-time records>,<on-time records squared>`: the number
    /// and the sums of those pictures that were on time (`on_time`), since the start.
    pub fn answer(&self) -> String {
        let n: Vec<String> = self.n.iter().map(|c| c.load(Ordering::Relaxed).to_string()).collect();
        let l = &self.latency;
        let (pictures, sum, squares, [on, on_sum, on_squares], mut recent) = {
            let r = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            (r.n, r.sum, r.squares, r.on_time, r.recent[..(r.n as usize).min(RECENT)].to_vec())
        };
        recent.sort_unstable();
        let at = |i: usize| recent.get(i).copied().unwrap_or(0);
        let (min, median, max) = (at(0), at(recent.len() / 2), at(recent.len().saturating_sub(1)));
        format!(
            "{},{},{},{},{pictures},{sum},{squares},{min},{median},{max},0,{on},{on_sum},{on_squares}",
            n.join(","),
            l.count(),
            secs(l, 0.5),
            secs(l, 0.99)
        )
    }
}

impl Default for Pictures {
    fn default() -> Pictures {
        Pictures::new()
    }
}

/// The pictures of the frame loop since the start (`:SYSTem:PIPeline:PICTures?`).
pub fn pictures() -> &'static Pictures {
    static P: Pictures = Pictures::new();
    &P
}

/// Whether a new picture is on time: the set its step's merge took was meant for this step or a later one (`target`,
/// `drawpipe::Merged::target`: the earliest step one of its batches was meant for), or had no target. Late when the step
/// the frame loop is in (`clock`, the one the merge counts a batch late by, `Record::published`) is past it: the batch
/// was shown a step or more after its own, together with the next one, and the picture holds the records of both. A
/// picture whose merge took nothing, or no step clock, is on time.
pub fn on_time(target: Option<u64>) -> bool {
    let step = clock().read().map(|at| at.step);
    target.zip(step).is_none_or(|(target, step)| target >= step)
}

#[cfg(test)]
thread_local! {
    /// tests: the step clock `on_time` reads on this thread (`own_clock`), the one of the thread's own pipe
    static CLOCK: std::cell::Cell<Option<&'static crate::pacing::Steps>> = const { std::cell::Cell::new(None) };
}

/// The step clock `on_time` reads: the frame loop's (`pacing::steps`), the one its pipe merges by; tests: the thread's
/// own (`own_clock`).
fn clock() -> &'static crate::pacing::Steps {
    #[cfg(test)]
    if let Some(steps) = CLOCK.with(std::cell::Cell::get) {
        return steps;
    }
    crate::pacing::steps()
}

/// Tests: `on_time` reads `steps` on the calling thread, the step clock of the pipe it owns, while the guard lives; the
/// guard puts back the clock before it when it is dropped, a panic included.
#[cfg(test)]
pub fn own_clock(steps: &'static crate::pacing::Steps) -> OwnClock {
    OwnClock(CLOCK.with(|c| c.replace(Some(steps))))
}

/// The guard of `own_clock`: the thread's clock before it.
#[cfg(test)]
#[must_use = "the clock is the thread's only while the guard lives"]
pub struct OwnClock(Option<&'static crate::pacing::Steps>);

#[cfg(test)]
impl Drop for OwnClock {
    fn drop(&mut self) {
        CLOCK.with(|c| c.set(self.0));
    }
}

#[cfg(test)]
mod tests;
