// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_system::memory::{rss, Action, Watchdog, HARD_BYTES, SOFT_BYTES};
use std::time::Duration;

fn at(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

#[test]
fn soft_crossing_warns_once_and_recovery_allows_another_warning() {
    let mut w = Watchdog::default();
    assert_eq!(w.sample(at(0), Some(SOFT_BYTES)), Action::None);
    assert_eq!(w.sample(at(1), Some(SOFT_BYTES + 1)), Action::Warn);
    assert_eq!(w.sample(at(2), Some(SOFT_BYTES + 1)), Action::None);
    assert_eq!(w.sample(at(3), None), Action::None);
    assert_eq!(w.sample(at(4), Some(SOFT_BYTES - 1)), Action::None);
    assert_eq!(w.sample(at(5), Some(SOFT_BYTES + 1)), Action::Warn);
}

#[test]
fn a_jump_over_both_thresholds_warns_and_stops_once_per_crossing() {
    let mut w = Watchdog::default();
    assert_eq!(w.sample(at(0), Some(SOFT_BYTES - 1)), Action::None);
    assert_eq!(w.sample(at(1), Some(HARD_BYTES + 1)), Action::WarnAndStop);
    assert!(w.recovering());
    assert_eq!(w.sample(at(2), Some(HARD_BYTES + 1)), Action::None);
    assert_eq!(w.sample(at(3), Some(SOFT_BYTES - 1)), Action::None);
    assert_eq!(w.sample(at(4), Some(HARD_BYTES + 1)), Action::WarnAndStop);
}

#[test]
fn hard_crossing_stops_once_and_only_continuous_growth_exits() {
    let mut w = Watchdog::default();
    assert_eq!(w.sample(at(0), Some(HARD_BYTES + 1)), Action::WarnAndStop);
    assert!(w.recovering());
    for second in 1..5 {
        assert_eq!(w.sample(at(second), Some(HARD_BYTES + 1 + second)), Action::None);
    }
    assert_eq!(w.sample(at(5) - Duration::from_nanos(1), Some(HARD_BYTES + 6)), Action::None);
    assert_eq!(w.sample(at(5), Some(HARD_BYTES + 6)), Action::Exit);
}

#[test]
fn large_but_stable_retained_memory_never_exits() {
    for bytes in [SOFT_BYTES + 1, HARD_BYTES, HARD_BYTES + 1, HARD_BYTES * 3 / 2] {
        let mut w = Watchdog::default();
        assert_eq!(w.sample(at(0), Some(HARD_BYTES * 2)), Action::WarnAndStop);
        for second in 1..=300 {
            assert_eq!(w.sample(at(second), Some(bytes)), Action::None);
            assert!(!w.recovering());
        }
    }
}

#[test]
fn falling_rss_releases_run_even_above_soft() {
    let mut w = Watchdog::default();
    assert_eq!(w.sample(at(0), Some(HARD_BYTES)), Action::Warn);
    assert!(!w.recovering());
    assert_eq!(w.sample(at(1), Some(HARD_BYTES + 1)), Action::Stop);
    assert_eq!(w.sample(at(2), Some(SOFT_BYTES)), Action::None);
    assert!(!w.recovering());
    assert_eq!(w.sample(at(3), Some(SOFT_BYTES - 1)), Action::None);
    assert!(!w.recovering());
    assert_eq!(w.sample(at(4), Some(HARD_BYTES + 1)), Action::WarnAndStop);
}

#[test]
fn falling_to_the_hard_limit_breaks_the_growth_window_even_above_soft() {
    let mut w = Watchdog::default();
    assert_eq!(w.sample(at(0), Some(HARD_BYTES + 1)), Action::WarnAndStop);
    for second in 1..5 {
        assert_eq!(w.sample(at(second), Some(HARD_BYTES + 1 + second)), Action::None);
    }
    assert_eq!(w.sample(at(5), Some(HARD_BYTES)), Action::None);
    assert_eq!(w.sample(at(6), Some(HARD_BYTES + 6)), Action::Stop);
    for second in 7..11 {
        assert_eq!(w.sample(at(second), Some(HARD_BYTES + second)), Action::None);
    }
    assert_eq!(w.sample(at(11), Some(HARD_BYTES + 11)), Action::Exit);
}

#[test]
fn a_plateau_or_fall_above_hard_restarts_the_full_growth_window() {
    for plateau in [HARD_BYTES + 3, HARD_BYTES + 4] {
        let mut w = Watchdog::default();
        assert_eq!(w.sample(at(0), Some(HARD_BYTES + 1)), Action::WarnAndStop);
        for second in 1..4 {
            assert_eq!(w.sample(at(second), Some(HARD_BYTES + 1 + second)), Action::None);
        }
        assert_eq!(w.sample(at(4), Some(plateau)), Action::None);
        assert!(!w.recovering());
        assert_eq!(w.sample(at(5), Some(HARD_BYTES + 5)), Action::Stop);
        for second in 6..10 {
            assert_eq!(w.sample(at(second), Some(HARD_BYTES + second)), Action::None);
        }
        assert_eq!(w.sample(at(10), Some(HARD_BYTES + 10)), Action::Exit);
    }
}

#[test]
fn missing_samples_and_long_polling_gaps_cannot_prove_a_leak() {
    for sample in [None, Some(HARD_BYTES + 20)] {
        let mut w = Watchdog::default();
        assert_eq!(w.sample(at(0), Some(HARD_BYTES + 1)), Action::WarnAndStop);
        for second in 1..5 {
            assert_eq!(w.sample(at(second), Some(HARD_BYTES + 1 + second)), Action::None);
        }
        assert_eq!(w.sample(at(20), sample), Action::None);
        assert!(w.recovering());
        let exit_second = if sample.is_some() { 26 } else { 27 };
        for second in 21..exit_second {
            assert_eq!(w.sample(at(second), Some(HARD_BYTES + second)), Action::None);
        }
        assert_eq!(w.sample(at(exit_second), Some(HARD_BYTES + exit_second)), Action::Exit);
    }
}

#[test]
fn a_missing_sample_at_the_deadline_cancels_exit_and_keeps_stop() {
    let mut w = Watchdog::default();
    assert_eq!(w.sample(at(0), Some(HARD_BYTES + 1)), Action::WarnAndStop);
    for second in 1..5 {
        assert_eq!(w.sample(at(second), Some(HARD_BYTES + 1 + second)), Action::None);
    }
    assert_eq!(w.sample(at(5), None), Action::None);
    assert!(w.recovering());
    assert_eq!(w.sample(at(6), Some(HARD_BYTES + 7)), Action::None);
    assert_eq!(w.sample(at(7), None), Action::None);
}

#[test]
fn samples_are_at_most_once_per_second() {
    let mut w = Watchdog::default();
    assert_eq!(w.sample(at(0), Some(SOFT_BYTES + 1)), Action::Warn);
    assert!(!w.due(Duration::from_millis(999)));
    assert_eq!(w.sample(Duration::from_millis(999), Some(HARD_BYTES + 1)), Action::None);
    assert_eq!(w.sample(at(1), Some(HARD_BYTES + 1)), Action::Stop);
}

#[test]
fn rss_requires_a_valid_non_overflowing_kibibyte_count() {
    assert_eq!(rss("Name: ui\nVmRSS:\t123 kB\n"), Some(123 * 1024));
    for bad in ["", "VmRSS: -1 kB", "VmRSS: 1 bytes", "VmRSS: 18446744073709551615 kB", "VmRSS: 4"] {
        assert_eq!(rss(bad), None, "{bad}");
    }
}

#[test]
fn a_restart_can_recover_at_a_high_plateau_but_needs_two_samples() {
    let mut w = Watchdog::after_exit();
    assert!(w.recovering());
    assert_eq!(w.sample(at(0), Some(HARD_BYTES + 1)), Action::Warn);
    assert!(w.recovering());
    assert_eq!(w.sample(at(1), Some(HARD_BYTES + 1)), Action::None);
    assert!(!w.recovering());
    assert_eq!(w.sample(at(2), Some(HARD_BYTES + 2)), Action::Stop);
    assert!(w.recovering());
}
