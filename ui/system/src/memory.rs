// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! RSS containment, separate from allocation limits and leak fixes. See docs/memory.md.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Leave room above the public capture/queue budgets, and below the unit's RAM (docs/memory.md).
pub const SOFT_BYTES: u64 = 1536 << 20;
pub const HARD_BYTES: u64 = 2048 << 20;
/// A clean memory-recovery exit, after the durable RUN latch is saved.
pub const RECOVERY_EXIT_CODE: i32 = 75;
pub const LATCH_PATH: &str = "/oos/memory-stop";
const SAMPLE_PERIOD: Duration = Duration::from_secs(1);
const RECOVERY_TIME: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Warn,
    Stop,
    WarnAndStop,
    Exit,
}

#[derive(Default)]
pub struct Watchdog {
    next: Duration,
    growth: Option<Duration>,
    previous: Option<u64>,
    stopped: bool,
    warned: bool,
}

impl Watchdog {
    /// A memory-exit restart needs measured recovery or stable RSS before RUN is accepted.
    pub fn after_exit() -> Self {
        Self { stopped: true, ..Default::default() }
    }

    pub fn due(&self, now: Duration) -> bool {
        now >= self.next
    }

    /// RUN stays inhibited while RSS grows; STOP itself is left for the user to release.
    pub fn recovering(&self) -> bool {
        self.stopped
    }

    /// Missing samples, long polling gaps and a plateau break the evidence of continued growth.
    pub fn sample(&mut self, now: Duration, rss: Option<u64>) -> Action {
        if !self.due(now) {
            return Action::None;
        }
        if now > self.next + SAMPLE_PERIOD {
            self.growth = None;
            self.previous = None;
        }
        self.next = now + SAMPLE_PERIOD;
        let Some(bytes) = rss else {
            self.growth = None;
            self.previous = None;
            return Action::None;
        };
        let rising = self.previous.is_none_or(|last| bytes > last);
        if !rising || bytes < SOFT_BYTES {
            self.stopped = false;
        }
        if bytes < SOFT_BYTES {
            self.warned = false;
        }
        if bytes > HARD_BYTES {
            if !self.stopped && rising {
                self.stopped = true;
                let warn = !std::mem::replace(&mut self.warned, true);
                self.growth = Some(now);
                self.previous = Some(bytes);
                return if warn { Action::WarnAndStop } else { Action::Stop };
            }
            if self.previous.is_some_and(|last| bytes > last) {
                let since = *self.growth.get_or_insert(now);
                self.previous = Some(bytes);
                if now.saturating_sub(since) >= RECOVERY_TIME {
                    return Action::Exit;
                }
            } else {
                self.growth = None;
            }
        } else {
            self.growth = None;
        }
        self.previous = Some(bytes);
        if bytes > SOFT_BYTES && !self.warned {
            self.warned = true;
            return Action::Warn;
        }
        Action::None
    }
}

/// Survives process restarts and reboots. File errors keep acquisition stopped.
pub struct RunLatch {
    path: PathBuf,
    held: bool,
}

impl RunLatch {
    pub fn load(path: &Path) -> Self {
        let held = match path.try_exists() {
            Ok(held) => held,
            Err(e) => {
                eprintln!("oos-ui: memory RUN latch: {e}; holding STOP");
                true
            }
        };
        Self { path: path.into(), held }
    }

    pub fn held(&self) -> bool {
        self.held
    }

    /// Persist before exiting: a failed write must never become an automatic acquisition restart.
    pub fn save(&mut self) -> std::io::Result<()> {
        use oos_hal::fsutil::{write_atomic, DirSync, Opts};
        self.held = true;
        write_atomic(
            &self.path,
            b"Press RUN to resume acquisition.\n",
            &Opts { dir_sync: DirSync::Required, ..Default::default() },
        )
    }

    /// Only an accepted RUN or Single clears the durable hold, after RSS recovery.
    pub fn run(&mut self) -> std::io::Result<()> {
        if self.held {
            match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            oos_hal::fsutil::sync_dir(&self.path)?;
            self.held = false;
        }
        Ok(())
    }
}

/// Linux reports VmRSS in KiB. A malformed, missing or overflowing count is unavailable, never zero.
pub fn rss(status: &str) -> Option<u64> {
    let mut fields = status.lines().find(|line| line.starts_with("VmRSS:"))?.split_whitespace();
    fields.next()?;
    let kb: u64 = fields.next()?.parse().ok()?;
    (fields.next()? == "kB").then_some(())?;
    kb.checked_mul(1024)
}
