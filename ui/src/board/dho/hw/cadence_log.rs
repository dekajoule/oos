// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! A line a second of how the held fills and reads of the locked cadence spend their step (`acq.cadence_log = on` in
//! system.conf or `OOS_CADENCE_LOG=1`, off by default): the means of the fill, the read, the read planned for it, the
//! time left to the slot (over the reads that ended by it) and the lateness past it (over those that ended past it),
//! and the time from the read before (docs/draw-pipeline-plan.md, step 3d). A diagnostic for measuring the slack of a
//! step on a unit; it changes nothing it logs.

use std::cell::RefCell;

/// The switch of the line (`on`).
pub(super) const CADENCE_LOG: crate::sysconf::Flag =
    crate::sysconf::Flag { key: "acq.cadence_log", env: Some("OOS_CADENCE_LOG"), on: "on" };

static ON: crate::board::policy::Switch = crate::board::policy::Switch::new(|| CADENCE_LOG.get());

/// Whether the line is written.
pub(super) fn on() -> bool {
    ON.get()
}

/// Sets `on` for the calling thread (tests).
#[cfg(test)]
pub(super) fn force(on: Option<bool>) {
    ON.force(on);
}

/// One held batch (`plan::Slot::read_done`), in us: its settings, records, the fill from its first record to its end,
/// the read after it, the read planned for those records, what was left to the slot when the read ended and how far
/// it ended past it, the time from the read before to its first record and to the ring's start (None: another
/// settings' read or more than a step before), and whether the lock is off for these settings (`ReadCost::off`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Held {
    pub stamp: u64,
    pub records: u32,
    pub fill_us: u64,
    pub read_us: u64,
    pub planned_us: u64,
    pub left_us: u64,
    pub late_us: u64,
    pub prep_us: Option<u64>,
    pub arm_us: Option<u64>,
    pub off: Option<bool>,
}

/// The held batches of the second being summed: the first one's time and the sums.
#[derive(Debug, Default)]
pub(super) struct Sums {
    stamp: u64,
    from_us: u64,
    n: u64,
    records: u64,
    fill_us: u64,
    read_us: u64,
    planned_us: u64,
    left: (u64, u64),
    late: (u64, u64),
    prep: (u64, u64),
    arm: (u64, u64),
    off: Option<bool>,
}

/// How long a line sums (us).
const EVERY_US: u64 = 1_000_000;

impl Sums {
    /// Adds the batch `h`, read by `now_us`: once a second has passed since the first batch of the sums, their line,
    /// and the sums start again; new settings start them again unlogged.
    pub(super) fn add(&mut self, now_us: u64, h: Held) -> Option<String> {
        if self.n > 0 && self.stamp != h.stamp {
            *self = Sums::default();
        }
        if self.n == 0 {
            (self.stamp, self.from_us) = (h.stamp, now_us);
        }
        self.n += 1;
        self.records += h.records as u64;
        self.fill_us += h.fill_us;
        self.read_us += h.read_us;
        self.planned_us += h.planned_us;
        let add = |s: &mut (u64, u64), v: Option<u64>| *s = (s.0 + v.unwrap_or(0), s.1 + u64::from(v.is_some()));
        // what was left over the reads that ended by the slot, how far past it over those that ended past it
        add(&mut self.left, (h.late_us == 0).then_some(h.left_us));
        add(&mut self.late, (h.late_us > 0).then_some(h.late_us));
        add(&mut self.prep, h.prep_us);
        add(&mut self.arm, h.arm_us);
        self.off = h.off;
        let us = now_us.saturating_sub(self.from_us);
        if us < EVERY_US {
            return None;
        }
        let n = self.n;
        let mean = |s: (u64, u64)| s.0.checked_div(s.1).map_or("-".to_string(), |m| m.to_string());
        let lock = match self.off {
            None => "deciding",
            Some(true) => "off",
            Some(false) => "on",
        };
        let line = format!(
            "cadence: {} held reads in {} ms, {:.1} records a read, lock {}; means in us: fill {} read {} planned {} \
             left to the slot {} late {} ({} reads), from the read before to the fill {} and to the ring {}",
            n,
            us / 1000,
            self.records as f64 / n as f64,
            lock,
            self.fill_us / n,
            self.read_us / n,
            self.planned_us / n,
            mean(self.left),
            mean(self.late),
            self.late.1,
            mean(self.prep),
            mean(self.arm),
        );
        *self = Sums::default();
        Some(line)
    }
}

thread_local! {
    /// the sums of the acquisition thread (the only one that reads)
    static SUMS: RefCell<Sums> = RefCell::new(Sums::default());
}

/// The held batch `h`, read by `now_us`: summed and logged once a second where `on`.
pub(super) fn note(now_us: u64, h: impl FnOnce() -> Held) {
    if !on() {
        return;
    }
    let h = h();
    if let Some(line) = SUMS.with(|s| s.borrow_mut().add(now_us, h)) {
        eprintln!("oos-ui hw: {}", line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: a line before a second has passed, means of the wrong sums (the time left or the lateness
    // averaged over all reads), a line mixing two settings, or the switch read from another key, on by default.
    #[test]
    fn a_line_a_second_of_the_means_of_one_settings() {
        CADENCE_LOG.check_both_files();
        assert!(!CADENCE_LOG.of(None, ""), "off by default");
        let h = |stamp, records, late_us| Held {
            stamp,
            records,
            fill_us: 3_000,
            read_us: 23_000,
            planned_us: 24_000,
            left_us: if late_us > 0 { 0 } else { 3_000 },
            late_us,
            prep_us: Some(1_000),
            arm_us: None,
            off: Some(false),
        };
        let mut s = Sums::default();
        assert_eq!(s.add(0, h(1, 24, 0)), None);
        assert_eq!(s.add(500_000, h(1, 22, 400)), None, "within the second");
        let line = s.add(1_000_000, h(1, 26, 0)).expect("a line after a second");
        assert!(line.starts_with("cadence: 3 held reads in 1000 ms, 24.0 records a read, lock on;"), "{}", line);
        assert!(
            line.contains("fill 3000 read 23000 planned 24000 left to the slot 3000 late 400 (1 reads)"),
            "{}",
            line
        );
        assert!(line.ends_with("to the fill 1000 and to the ring -"), "{}", line);
        // new settings start the sums again, unlogged
        assert_eq!(s.add(2_000_000, h(1, 24, 0)), None);
        assert_eq!(s.add(2_900_000, h(2, 24, 0)), None, "new settings");
        assert_eq!(s.add(3_500_000, h(2, 24, 0)), None, "a second from the first of the new settings");
        let line = s.add(3_900_000, h(2, 24, 0)).expect("a line after a second");
        assert!(line.contains("left to the slot 3000 late - (0 reads)"), "{}", line);
    }

    // Break it catches: the batch summed or its values taken although the line is off.
    #[test]
    fn nothing_is_taken_while_it_is_off() {
        force(Some(false));
        note(0, || panic!("taken although off"));
        force(None);
    }
}
