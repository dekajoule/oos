// SPDX-License-Identifier: GPL-2.0-or-later
//! Failed mandatory C2H reads stop capture before it is configured again,
//! with a bounded STOPPED poll and short service steps (docs/protocols/acquisition-start.md).
//! The timeout backoff idea comes from fumingcaps' fork yottabytesolutions/oos (release v0.2.2).

use oos_hal::dho::{
    boot::Clock,
    bus::{Bus, Grouped},
    scu, seq,
};

/// Shortest time between two log lines of timeouts.
const LOG_PERIOD_US: u64 = 5_000_000;
/// Wait before the next arm after the second timeout in a row; doubled for each further one.
const BACKOFF_FIRST_US: u64 = 1_000_000;
/// Longest wait before the next arm.
const BACKOFF_MAX_US: u64 = 30_000_000;

/// Every how many batches a read is made to stall (`DmaBuf::stall_next_read`): `OOS_DMA_STALL=<n>` in the environment,
/// for a test of this path on a unit. None without it.
fn stall_every() -> Option<u64> {
    static N: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::env::var("OOS_DMA_STALL").ok().and_then(|v| v.trim().parse().ok()).filter(|&n| n > 0))
}

/// C2H failures and their bounded stop, with the wait before the next capture.
#[derive(Default)]
pub(super) struct DmaFault {
    /// capture/recovery failures in a row (none since the last read that succeeded)
    in_row: u32,
    /// None: no stop pending; otherwise (polls done, earliest stop attempt in us).
    stopping: Option<(u8, u64)>,
    /// no arm before this time (the loop's clock, us)
    until_us: u64,
    /// when the last line was logged
    logged_us: Option<u64>,
    /// timeouts not yet in a log line
    unlogged: u64,
    /// batches since the start, for `stall_every`
    batches: u64,
}

impl DmaFault {
    /// A timeout at `now_us`: the line to log, when one is due (with the timeouts since the last line).
    pub(super) fn timeout(&mut self, now_us: u64, error: &str) -> Option<String> {
        self.failed(now_us);
        self.unlogged += 1;
        let wait = backoff_us(self.in_row);
        crate::board::pipe::Counters::add(&crate::board::pipe::counters().dma_timeouts, 1);
        if self.logged_us.is_some_and(|t| now_us.saturating_sub(t) < LOG_PERIOD_US) {
            return None;
        }
        let line = format!(
            "acquire: {} ({} since the last line, {} in a row; next arm in {} ms)",
            error,
            self.unlogged,
            self.in_row,
            wait / 1000
        );
        (self.logged_us, self.unlogged) = (Some(now_us), 0);
        Some(line)
    }

    /// No capture work while this returns true. STOP requests are serviced by the caller between steps.
    pub(super) fn service(
        &mut self,
        state: &mut seq::State,
        bar: &mut impl Bus,
        clock: &mut impl Clock,
    ) -> (bool, Option<String>) {
        let now = clock.now_us();
        let Some((polls, retry)) = self.stopping else {
            if self.waiting(now) {
                clock.sleep_us((self.until_us - now).min(20_000));
            }
            return (self.waiting(now), None);
        };
        if polls == 0 {
            if now < retry {
                clock.sleep_us((retry - now).min(20_000));
                return (true, None);
            }
            Self::disarm(state, bar);
        }
        let status = bar.rd(0x4034);
        if status == u32::MAX {
            self.in_row = self.in_row.saturating_add(1).max(2);
            self.until_us = now.saturating_add(backoff_us(self.in_row));
            self.stopping = Some((0, self.until_us));
            return (
                true,
                Some(format!("DMA recovery: link fault (all ones); retry in {} ms", backoff_us(self.in_row) / 1000)),
            );
        }
        // The start sequence also goes on after ten polls. A readable status without STOPPED must not
        // prevent reconfiguration forever (record-play.md's compression/TX-length stall).
        if status & scu::status::STOPPED != 0 || polls + 1 >= 10 {
            self.stopping = None;
            let line = (status & scu::status::STOPPED == 0)
                .then(|| "DMA recovery: STOPPED absent after ten polls; reconfigure".into());
            if self.waiting(now) {
                clock.sleep_us((self.until_us - now).min(20_000));
            }
            return (self.waiting(now), line);
        }
        self.stopping = Some((polls + 1, 0));
        clock.sleep_us(20_000);
        (true, None)
    }

    /// The recovery's only disarm owner, shared by its initial stop and its retries.
    fn disarm(state: &mut seq::State, bar: &mut impl Bus) {
        let mut writes = Vec::new();
        scu::stop_sequence(&mut writes, &mut state.sh);
        Grouped(bar).apply(&writes);
        bar.settle();
    }

    /// A transfer failed without a timeout: stop too, without counting a driver timeout.
    pub(super) fn failed(&mut self, now_us: u64) {
        self.in_row = self.in_row.saturating_add(1);
        self.until_us = now_us.saturating_add(backoff_us(self.in_row));
        self.stopping = Some((0, 0));
    }

    /// Whether the read of the batch about to be armed is made to stall (`stall_every`).
    pub(super) fn stall_due(&mut self) -> bool {
        stall_every().is_some_and(|n| {
            self.batches += 1;
            self.batches.is_multiple_of(n)
        })
    }

    /// Whether the next arm waits at `now_us`.
    pub(super) fn waiting(&self, now_us: u64) -> bool {
        now_us < self.until_us
    }

    /// A read succeeded: the series ends.
    pub(super) fn read_ok(&mut self) {
        (self.in_row, self.until_us) = (0, 0);
    }
}

/// The wait before the next arm after the `n`th failure in a row: none after the first.
fn backoff_us(n: u32) -> u64 {
    match n {
        0 | 1 => 0,
        n => BACKOFF_FIRST_US.saturating_mul(1 << (n - 2).min(16)).min(BACKOFF_MAX_US),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeouts_in_a_row_wait_longer_and_a_good_read_ends_the_series() {
        let mut f = DmaFault::default();
        let s = 1_000_000;
        // the first one: logged, taken again at once
        assert!(f.timeout(10 * s, "c2h DMA timeout").is_some());
        assert!(!f.waiting(10 * s));
        // the second: 1 s, not logged within 5 s of the first
        assert!(f.timeout(11 * s, "c2h DMA timeout").is_none());
        assert!(f.waiting(11 * s) && !f.waiting(12 * s));
        // then 2 s, 4 s, ... up to 30 s; the line counts what it did not log
        let line = f.timeout(16 * s, "c2h DMA timeout").unwrap();
        assert!(line.contains("2 since the last line, 3 in a row; next arm in 2000 ms"), "{}", line);
        for _ in 0..20 {
            f.timeout(100 * s, "x");
        }
        assert!(f.waiting(129 * s) && !f.waiting(130 * s), "at most 30 s");
        f.read_ok();
        assert!(!f.waiting(100 * s));
        f.timeout(200 * s, "x");
        assert!(!f.waiting(200 * s), "a new series starts at once");
    }
}
