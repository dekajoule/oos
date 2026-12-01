// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The stage clocks of the pipeline (ADR 0088, decisions 7 and 11): per stage the wall time, kept as a tail, so a
//! stage that is fast on average but slow now and then shows in its 99th percentile. A stage is timed once per unit
//! of work (a step of the screen, a share of a pass), never per sample. The frame loop on the scope times its parts
//! (`Device::frame` and `Device::show_finished_frame` in main.rs), and each thread its share of a pass the frame loop
//! spreads over its helpers (`fastdraw::together`); the acquisition and the workers join with the later steps of the
//! migration (docs/draw-pipeline-plan.md). The clocks run only after `start`, which the scope's loop calls, so a script
//! on a computer times nothing and answers the same each time. `:SYSTem:PIPeline:STAGes?` reads them.
//!
//! CPU time per stage is not taken yet: the kernel's run time in `/proc/thread-self/schedstat` moves only when the
//! kernel accounts the thread (a tick or a switch), so a difference of two readings can hold time of an earlier stage.
//! A valid per-thread clock comes in its own change.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    /// one thread's share of a pass the frame loop spreads over itself and its helper threads on the small cores (the
    /// fast route's records, placing and drawing bands), per thread and pass
    Help,
}

impl Stage {
    pub const ALL: [Stage; 5] = [Stage::Step, Stage::Render, Stage::Present, Stage::Show, Stage::Help];

    /// The name in the remote answer.
    pub fn name(self) -> &'static str {
        match self {
            Stage::Step => "STEP",
            Stage::Render => "REND",
            Stage::Present => "PRES",
            Stage::Show => "SHOW",
            Stage::Help => "HELP",
        }
    }
}

static WALL: [Tail; Stage::ALL.len()] = [const { Tail::new() }; Stage::ALL.len()];

/// Whether the clocks run (`start`).
static ON: AtomicBool = AtomicBool::new(false);

/// The clocks run from now on (the scope's loop).
pub fn start() {
    ON.store(true, Ordering::Relaxed);
}

/// The wall-time tail of stage `s` since the start.
pub fn wall(s: Stage) -> &'static Tail {
    &WALL[s as usize]
}

/// A point in time, from which the next stage is timed (`lap`).
pub struct Mark(Instant);

impl Mark {
    pub fn now() -> Mark {
        Mark(Instant::now())
    }

    /// The stage that ran since this mark ends now: its time goes into its tail while the clocks run (`start`), and
    /// the mark moves on.
    pub fn lap(&mut self, s: Stage) {
        let next = Instant::now();
        if ON.load(Ordering::Relaxed) {
            wall(s).add(next.duration_since(self.0).as_nanos() as u64);
        }
        self.0 = next;
    }
}

/// The answer of `:SYSTem:PIPeline:STAGes?`: per stage `<name>,<count>,<p50>,<p99>` of its wall time in seconds, the
/// stages separated by `;`. A percentile of a stage nothing timed yet is 9.9E37.
pub fn answer() -> String {
    let s = |t: &Tail, q: f64| t.quantile(q).map_or("9.9E37".to_string(), |ns| format!("{:.3E}", ns as f64 * 1e-9));
    Stage::ALL
        .iter()
        .map(|&st| {
            let w = wall(st);
            format!("{},{},{},{}", st.name(), w.count(), s(w, 0.5), s(w, 0.99))
        })
        .collect::<Vec<_>>()
        .join(";")
}

#[cfg(test)]
mod tests;
