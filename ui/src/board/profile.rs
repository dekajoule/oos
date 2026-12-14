// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The profile a board hands the draw pipeline next to its kernel table (ADR 0088, decisions 9 to 11): the hardware
//! the hot structures are to be sized against (line size, vector width, cores and caches per cluster) and the service
//! terms of its source. The values are the family's documented ones (`Board::profile`); a value the kernel reports at
//! run time only checks them (`check`) and replaces none. A family without a profile gets `SAFE`: the plan page's
//! assumed figures, an unknown number of cores (so no worker's L2 share) and every service term unknown. So far the
//! profile is declared and shown on System info; no stage schedules or sizes from it yet. When one does, it reads the
//! profile without naming a core, cache or SoC (ADR 0074).

use std::path::Path;

/// The cores of one cluster: how many (0: not known), whether they are the fast ones, and their caches in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cluster {
    pub cores: usize,
    pub big: bool,
    /// first-level data cache of each core
    pub l1d: usize,
    /// second-level cache, shared by the cluster's cores
    pub l2: usize,
}

/// One service term of the source: None until measured, then its median and 99th percentile in nanoseconds.
/// Whoever consumes an unknown term takes its own conservative bound for it.
pub type Term = Option<(u64, u64)>;

/// What the source costs per unit of work, as the plan prices it (ADR 0088 decision 9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Service {
    /// per batch: arming, the read's set-up and the hand-over
    pub fixed: Term,
    /// per KiB read
    pub byte: Term,
    /// per transfer descriptor
    pub descriptor: Term,
    /// per record
    pub record: Term,
    /// per dirty area of a picture
    pub dirty_area: Term,
    /// reads the source serves at once
    pub parallel: usize,
}

impl Service {
    pub const UNKNOWN: Service =
        Service { fixed: None, byte: None, descriptor: None, record: None, dirty_area: None, parallel: 1 };

    /// (measured terms, all terms)
    pub fn measured(&self) -> (usize, usize) {
        let t = [self.fixed, self.byte, self.descriptor, self.record, self.dirty_area];
        (t.iter().filter(|t| t.is_some()).count(), t.len())
    }
}

/// The board's profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    /// cache line in bytes: no two workers write the same one
    pub line: usize,
    /// vector width in bytes: hot arrays are aligned to it
    pub vector: usize,
    /// the clusters, the little ones first
    pub clusters: &'static [Cluster],
    pub service: Service,
}

/// The profile of a family that brings none: the plan page's assumed figures (64-byte lines, 32 KiB L1 data, 256 KiB L2
/// for a cluster, 128-bit vectors), a cluster of an unknown number of cores, and nothing about its source known.
pub const SAFE: Profile = Profile {
    line: 64,
    vector: 16,
    clusters: &[Cluster { cores: 0, big: false, l1d: 32 << 10, l2: 256 << 10 }],
    service: Service::UNKNOWN,
};

impl Profile {
    /// The cluster the drawing workers run on: the little cores where there are both kinds (they leave the big ones
    /// to the frame loop and the acquisition thread), else the only one.
    pub fn workers(&self) -> Cluster {
        let c = self.clusters;
        c.iter().find(|c| !c.big).or(c.first()).copied().unwrap_or(SAFE.clusters[0])
    }

    /// A worker's budget (ADR 0088 decision 10): its core's first-level data cache, for what one unit of work writes
    /// at random, and its share of the cluster's second-level cache, for its other state; the share is unknown while
    /// the profile does not know how many cores, and so workers, the cluster has.
    pub fn worker_budget(&self) -> (usize, Option<usize>) {
        let w = self.workers();
        (w.l1d, (w.cores > 0).then(|| w.l2 / w.cores))
    }

    /// Whether the kernel's view of the cores (`read`) agrees with the profile: the kinds of core and their counts
    /// always, the cache and line sizes where the kernel reports them (the RK3399's device tree names the caches
    /// without their sizes). The profile stays as it is either way; the answer is for the System info page.
    pub fn check(&self, seen: &[Seen]) -> Agreement {
        if seen.is_empty() {
            return Agreement::Unread;
        }
        // the cores grouped by capacity, the smaller first: the profile's clusters in its order
        let mut caps: Vec<u32> = seen.iter().map(|s| s.capacity).collect();
        caps.sort_unstable();
        caps.dedup();
        if caps.len() != self.clusters.len() {
            return Agreement::Differs(Mismatch::Kinds { seen: caps.len(), profile: self.clusters.len() });
        }
        let mut complete = true;
        // a reported value that is not the profile's
        let mut off = |got: Option<usize>, want: usize| {
            complete &= got.is_some();
            got.is_some_and(|g| g != want)
        };
        for (cap, c) in caps.iter().zip(self.clusters) {
            let cores: Vec<&Seen> = seen.iter().filter(|s| s.capacity == *cap).collect();
            if c.cores > 0 && cores.len() != c.cores {
                return Agreement::Differs(Mismatch::Cores { capacity: *cap, seen: cores.len(), profile: c.cores });
            }
            for s in cores {
                if off(s.l1d, c.l1d) || off(s.l2, c.l2) {
                    return Agreement::Differs(Mismatch::Caches { capacity: *cap });
                }
                if off(s.line, self.line) {
                    return Agreement::Differs(Mismatch::Line { seen: s.line.unwrap_or(0), profile: self.line });
                }
            }
        }
        Agreement::Agrees { complete }
    }
}

/// The first value of the kernel's view that is not the profile's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mismatch {
    /// kinds of core (distinct capacities)
    Kinds { seen: usize, profile: usize },
    /// cores of one kind
    Cores { capacity: u32, seen: usize, profile: usize },
    /// a cache size of the cores of one kind
    Caches { capacity: u32 },
    /// the line size in bytes
    Line { seen: usize, profile: usize },
}

/// What the kernel reports of one core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub capacity: u32,
    pub l1d: Option<usize>,
    pub l2: Option<usize>,
    pub line: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Agreement {
    /// every reported value agrees; `complete` when the kernel reports cache and line sizes too
    Agrees { complete: bool },
    /// what differs first
    Differs(Mismatch),
    /// no core reported
    Unread,
}

/// The cores as the kernel reports them under `root` (`/sys/devices/system/cpu`): capacity, first-level data cache,
/// second-level cache and line size of each. A core without `cpu_capacity` counts as capacity 1024 (all alike).
pub fn read(root: &Path) -> Vec<Seen> {
    let text = |p: &Path| std::fs::read_to_string(p).ok().map(|s| s.trim().to_string());
    let mut cpus: Vec<(usize, std::path::PathBuf)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_str()?.strip_prefix("cpu")?.parse().ok()?;
            Some((n, e.path()))
        })
        .collect();
    cpus.sort();
    cpus.iter()
        .map(|(_, d)| {
            let capacity = text(&d.join("cpu_capacity")).and_then(|s| s.parse().ok()).unwrap_or(1024);
            let (mut l1d, mut l2, mut line) = (None, None, None);
            for i in 0..8 {
                let c = d.join("cache").join(format!("index{}", i));
                let (Some(level), Some(kind)) = (text(&c.join("level")), text(&c.join("type"))) else { continue };
                let size = text(&c.join("size")).and_then(|s| size(&s));
                match (level.as_str(), kind.as_str()) {
                    ("1", "Data") => {
                        l1d = size;
                        line = text(&c.join("coherency_line_size")).and_then(|s| s.parse().ok());
                    }
                    ("2", "Unified") => l2 = size,
                    _ => {}
                }
            }
            Seen { capacity, l1d, l2, line }
        })
        .collect()
}

/// A cache size as sysfs writes it ("32K", "1024K", "1M", or bytes).
fn size(s: &str) -> Option<usize> {
    let (n, unit) = match s.strip_suffix('K') {
        Some(n) => (n, 1 << 10),
        None => match s.strip_suffix('M') {
            Some(n) => (n, 1 << 20),
            None => (s, 1),
        },
    };
    n.parse::<usize>().ok().map(|n| n * unit)
}

// on the DHO800/DHO900's own frames and board: the MHO900 build runs its board's tests (`board::mho`)
#[cfg(all(test, oos_board = "dho"))]
mod tests;
