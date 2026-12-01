// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The stage clocks of the pipeline (ADR 0088, decisions 7 and 11): per stage the wall time and the CPU time of the
//! thread that ran it, each kept as a tail, so a stage that is fast on average but slow now and then shows in its
//! 99th percentile. A stage is timed once per unit of work (a step of the screen), never per sample. The frame loop on
//! the scope times its three parts (`Device::frame` in main.rs); the acquisition, the workers and the helper join
//! with the later steps of the migration (docs/draw-pipeline-plan.md). `:SYSTem:PIPeline:STAGes?` reads them.
//!
//! The CPU time comes from `/proc/thread-self/schedstat` (the kernel's run time of the calling thread). The kernel
//! adds to that number only when it accounts the thread, at a scheduler tick (every 4 ms on the scope's kernel, HZ
//! 250) or a switch, so a single reading is off by up to a tick, and a stage without such a point between its two
//! readings has no CPU time: it is left out of the CPU tail, as it is where the file is missing. An unknown time
//! never passes as zero. An exact per-thread clock (`clock_gettime` with the thread's CPU clock) needs `unsafe`.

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
    /// its picture, on the CPU or handed to the GPU helper
    Render,
    /// putting it on the panel and the monitor
    Present,
}

impl Stage {
    pub const ALL: [Stage; 3] = [Stage::Step, Stage::Render, Stage::Present];

    /// The name in the remote answer.
    pub fn name(self) -> &'static str {
        match self {
            Stage::Step => "STEP",
            Stage::Render => "REND",
            Stage::Present => "PRES",
        }
    }
}

/// One stage's tails.
pub struct Clocks {
    pub wall: Tail,
    pub cpu: Tail,
}

static CLOCKS: [Clocks; Stage::ALL.len()] = [const { Clocks { wall: Tail::new(), cpu: Tail::new() } }; 3];

/// The tails of stage `s` since the start.
pub fn clocks(s: Stage) -> &'static Clocks {
    &CLOCKS[s as usize]
}

/// A point in time on the calling thread, from which the next stage is timed (`lap`).
pub struct Mark {
    wall: Instant,
    cpu: Option<u64>,
}

impl Mark {
    pub fn now() -> Mark {
        Mark { wall: Instant::now(), cpu: thread_cpu_ns() }
    }

    /// The stage that ran since this mark ends now: its wall and CPU time go into its tails, and the mark moves on.
    pub fn lap(&mut self, s: Stage) {
        let next = Mark::now();
        let wall = next.wall.duration_since(self.wall).as_nanos() as u64;
        add(clocks(s), wall, cpu_between(self.cpu, next.cpu));
        *self = next;
    }
}

/// The CPU time between two readings of the thread's run time. The kernel adds to it only when it accounts the
/// thread (a scheduler tick, a switch); between two readings without such a point the time is unknown, not zero.
fn cpu_between(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    a.zip(b).map(|(a, b)| b.saturating_sub(a)).filter(|&d| d > 0)
}

/// One timing of a stage: the CPU time where it is known.
fn add(c: &Clocks, wall_ns: u64, cpu_ns: Option<u64>) {
    c.wall.add(wall_ns);
    if let Some(ns) = cpu_ns {
        c.cpu.add(ns);
    }
}

/// The calling thread's CPU time so far in nanoseconds: the first field of `/proc/thread-self/schedstat`, read with
/// one system call from a file the thread keeps open. None where the kernel has no such file.
pub fn thread_cpu_ns() -> Option<u64> {
    use std::os::unix::fs::FileExt;
    thread_local! {
        static FILE: Option<std::fs::File> = std::fs::File::open("/proc/thread-self/schedstat").ok();
    }
    FILE.with(|f| {
        let mut b = [0u8; 64];
        let n = f.as_ref()?.read_at(&mut b, 0).ok()?;
        schedstat_ns(&b[..n])
    })
}

/// The run time from a schedstat line ("<run ns> <wait ns> <slices>").
fn schedstat_ns(line: &[u8]) -> Option<u64> {
    std::str::from_utf8(line).ok()?.split_whitespace().next()?.parse().ok()
}

/// The answer of `:SYSTem:PIPeline:STAGes?`: per stage `<name>,<count>,<wall p50>,<wall p99>,<CPU p50>,<CPU p99>`,
/// times in seconds, the stages separated by `;`. An unknown percentile (nothing timed, or no CPU clock) is 9.9E37.
pub fn answer() -> String {
    let s = |t: &Tail, q: f64| t.quantile(q).map_or("9.9E37".to_string(), |ns| format!("{:.3E}", ns as f64 * 1e-9));
    Stage::ALL
        .iter()
        .map(|&st| {
            let c = clocks(st);
            format!(
                "{},{},{},{},{},{}",
                st.name(),
                c.wall.count(),
                s(&c.wall, 0.5),
                s(&c.wall, 0.99),
                s(&c.cpu, 0.5),
                s(&c.cpu, 0.99)
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

#[cfg(test)]
mod tests;
