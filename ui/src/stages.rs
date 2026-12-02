// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The stage clocks of the pipeline (ADR 0088, decisions 7 and 11): per stage the wall time, kept as a tail, so a
//! stage that is fast on average but slow now and then shows in its 99th percentile. A stage is timed once per unit
//! of work (a step of the screen), never per sample. The frame loop on the scope times its parts (`Device::frame` and
//! `Device::show_finished_frame` in main.rs); the acquisition, the workers and the helper join with the later steps of
//! the migration (docs/draw-pipeline-plan.md). `:SYSTem:PIPeline:STAGes?` reads them.
//!
//! Next to the wall time each stage gets its CPU time: the thread's CPU clock (`CLOCK_THREAD_CPUTIME_ID`), read at
//! the same marks. The kernel brings that clock up to date when it is read, so a difference of two readings holds only
//! the time the thread ran between them; the run time in `/proc/thread-self/schedstat` moves only at a tick or a switch
//! and would hand time of one stage to the next. A stage's marks are taken on one thread.

use std::sync::atomic::{AtomicU64, Ordering};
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
}

impl Stage {
    pub const ALL: [Stage; 4] = [Stage::Step, Stage::Render, Stage::Present, Stage::Show];

    /// The name in the remote answer.
    pub fn name(self) -> &'static str {
        match self {
            Stage::Step => "STEP",
            Stage::Render => "REND",
            Stage::Present => "PRES",
            Stage::Show => "SHOW",
        }
    }
}

static WALL: [Tail; Stage::ALL.len()] = [const { Tail::new() }; 4];
static CPU: [Tail; Stage::ALL.len()] = [const { Tail::new() }; 4];

/// The wall-time tail of stage `s` since the start.
pub fn wall(s: Stage) -> &'static Tail {
    &WALL[s as usize]
}

/// The CPU-time tail of stage `s` since the start: the time its thread ran.
pub fn cpu(s: Stage) -> &'static Tail {
    &CPU[s as usize]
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

    /// The stage that ran since this mark ends now: its wall and CPU time go into its tails, and the mark moves on.
    pub fn lap(&mut self, s: Stage) {
        let next = Mark::now();
        wall(s).add(next.0.duration_since(self.0).as_nanos() as u64);
        if let (Some(a), Some(b)) = (self.1, next.1) {
            cpu(s).add(b.saturating_sub(a));
        }
        *self = next;
    }
}

/// The answer of `:SYSTem:PIPeline:STAGes?`: per stage `<name>,<count>,<p50>,<p99>,<cpu p50>,<cpu p99>`, its wall
/// and CPU time in seconds, the stages separated by `;`. A percentile of a stage nothing timed yet is 9.9E37.
pub fn answer() -> String {
    answer_of(&WALL, &CPU)
}

/// The answer from the tails `wall` and `cpu`, one of each per stage in the order of `Stage::ALL`.
fn answer_of(wall: &[Tail], cpu: &[Tail]) -> String {
    let s = |t: &Tail, q: f64| t.quantile(q).map_or("9.9E37".to_string(), |ns| format!("{:.3E}", ns as f64 * 1e-9));
    Stage::ALL
        .iter()
        .map(|&st| {
            let (w, c) = (&wall[st as usize], &cpu[st as usize]);
            format!("{},{},{},{},{},{}", st.name(), w.count(), s(w, 0.5), s(w, 0.99), s(c, 0.5), s(c, 0.99))
        })
        .collect::<Vec<_>>()
        .join(";")
}

#[cfg(test)]
mod tests;
