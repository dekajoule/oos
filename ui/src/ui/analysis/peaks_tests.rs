// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The tracker on made-up sequences of lines: the clock is the test's, a step is an update of the spectrum.

use super::*;

const CH1: WaveId = WaveId::Ch(0);

/// A grid of 10 Hz points with 30 Hz RBW: lines within 20 Hz are the same line.
fn grid() -> Spectrum {
    Spectrum { df: 10.0, rbw: 30.0, ..Default::default() }
}

fn m(f: f64, dbv: f64) -> Marker {
    Marker { f, dbv }
}

fn freqs(t: &Tracker) -> Vec<f64> {
    t.rows().map(|r| r.m.f).collect()
}

fn values(t: &Tracker) -> Vec<Marker> {
    t.rows().map(|r| r.m).collect()
}

/// (frequency, number of the marker) of each row, from the top
fn numbers(t: &Tracker) -> Vec<(f64, usize)> {
    t.rows().map(|r| (r.m.f, r.n)).collect()
}

/// `found` at `t0`, `t0 + dt`, ... up to `t1`.
fn repeat(t: &mut Tracker, found: &[Marker], t0: f64, t1: f64, dt: f64) {
    let mut now = t0;
    while now <= t1 + 1e-9 {
        t.update(CH1, false, &grid(), found, now);
        now += dt;
    }
}

#[test]
fn the_first_update_lists_its_lines_at_once() {
    let mut t = Tracker::default();
    t.update(CH1, false, &grid(), &[m(3000.0, -20.0), m(1000.0, -10.0)], 5.0);
    assert_eq!(freqs(&t), [1000.0, 3000.0]);
}

#[test]
fn a_new_line_is_listed_after_it_was_seen_for_qualify_s() {
    let mut t = Tracker::default();
    let one = [m(1000.0, -10.0)];
    let two = [m(1000.0, -10.0), m(2000.0, -30.0)];
    t.update(CH1, false, &grid(), &one, 0.0);
    repeat(&mut t, &two, 0.1, 0.1 + QUALIFY_S - 0.05, 0.1);
    assert_eq!(freqs(&t), [1000.0], "still being seen");
    t.update(CH1, false, &grid(), &two, 0.11 + QUALIFY_S);
    assert_eq!(freqs(&t), [1000.0, 2000.0]);
}

#[test]
fn a_line_that_comes_and_goes_is_never_listed() {
    let mut t = Tracker::default();
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0)], 0.0);
    for k in 1..60 {
        let found: &[Marker] = if k % 2 == 0 { &[m(1000.0, -10.0), m(4000.0, -40.0)] } else { &[m(1000.0, -10.0)] };
        t.update(CH1, false, &grid(), found, k as f64 * 0.1);
        assert_eq!(freqs(&t), [1000.0], "update {}", k);
    }
}

#[test]
fn a_missing_line_keeps_its_row_and_values_until_release_s() {
    let mut t = Tracker::default();
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0), m(2000.0, -25.0)], 0.0);
    t.update(CH1, false, &grid(), &[m(1000.0, -11.0), m(2000.0, -26.0)], 0.1);
    repeat(&mut t, &[m(1000.0, -11.0)], 0.2, 0.2 + RELEASE_S - 0.05, 0.1);
    assert_eq!(values(&t), [m(1000.0, -11.0), m(2000.0, -26.0)], "held with its last values");
    t.update(CH1, false, &grid(), &[m(1000.0, -11.0)], 0.21 + RELEASE_S);
    assert_eq!(freqs(&t), [1000.0]);
}

#[test]
fn a_line_back_before_release_keeps_its_row() {
    let mut t = Tracker::default();
    let both = [m(1000.0, -10.0), m(2000.0, -25.0)];
    t.update(CH1, false, &grid(), &both, 0.0);
    repeat(&mut t, &[m(1000.0, -10.0)], 0.1, 0.8, 0.1);
    t.update(CH1, false, &grid(), &both, 0.9);
    repeat(&mut t, &[m(1000.0, -10.0)], 1.0, 1.7, 0.1);
    assert_eq!(freqs(&t), [1000.0, 2000.0], "missing since 1.0 s, not since 0.1 s");
}

#[test]
fn the_clock_alone_lists_and_releases_lines() {
    // Stop or Single: no new spectrum, the rows still follow the last one
    let mut t = Tracker::default();
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0), m(2000.0, -25.0)], 0.0);
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0), m(3000.0, -30.0)], 0.1);
    t.tick(0.1 + QUALIFY_S - 0.05, false);
    assert_eq!(freqs(&t), [1000.0, 2000.0]);
    t.tick(0.11 + QUALIFY_S, false);
    assert_eq!(freqs(&t), [1000.0, 3000.0]);
}

#[test]
fn a_line_is_matched_within_two_points_or_half_the_rbw() {
    let mut t = Tracker::default();
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0)], 0.0);
    // drifts 20 Hz an update, 1 kHz in all: the same row
    for k in 1..=50 {
        t.update(CH1, false, &grid(), &[m(1000.0 + 20.0 * k as f64, -10.0)], k as f64 * 0.1);
        assert_eq!(t.rows().count(), 1, "update {}", k);
    }
    // a jump of more than 20 Hz is another line: the old one is held, the new one qualifies
    t.update(CH1, false, &grid(), &[m(2025.0, -10.0)], 5.1);
    assert_eq!(freqs(&t), [2000.0]);
    let rbw = Spectrum { df: 10.0, rbw: 100.0, ..Default::default() };
    t.update(CH1, false, &rbw, &[m(2000.0, -10.0)], 5.2);
    t.update(CH1, false, &rbw, &[m(2045.0, -10.0)], 5.3);
    assert_eq!(freqs(&t), [2045.0], "within RBW / 2 = 50 Hz");
}

#[test]
fn listed_lines_choose_first() {
    let mut t = Tracker::default();
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0)], 0.0);
    // a line still being seen at 1025 Hz is nearer to the next 1018 Hz than the listed line at 1000 Hz ...
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0), m(1025.0, -40.0)], 0.1);
    t.update(CH1, false, &grid(), &[m(1018.0, -10.0)], 0.2);
    // ... but the listed line takes it, and the other one is dropped
    assert_eq!(values(&t), [m(1018.0, -10.0)]);
    t.tick(0.2 + QUALIFY_S + RELEASE_S, false);
    assert_eq!(freqs(&t), [1018.0]);
}

#[test]
fn rows_by_level_change_places_only_beyond_level_db() {
    let mut t = Tracker::default();
    t.order(true);
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0), m(2000.0, -10.5)], 0.0);
    assert_eq!(freqs(&t), [1000.0, 2000.0]);
    // the levels cross by 0.8 dB: the rows stay
    t.update(CH1, false, &grid(), &[m(1000.0, -10.4), m(2000.0, -9.6)], 0.1);
    assert_eq!(freqs(&t), [1000.0, 2000.0]);
    // by 1.4 dB: they change places
    t.update(CH1, false, &grid(), &[m(1000.0, -10.7), m(2000.0, -9.3)], 0.2);
    assert_eq!(freqs(&t), [2000.0, 1000.0]);
    // a new order sorts at once, also by level again
    t.order(false);
    assert_eq!(freqs(&t), [1000.0, 2000.0]);
    t.update(CH1, false, &grid(), &[m(1000.0, -9.9), m(2000.0, -9.5)], 0.3);
    t.order(true);
    assert_eq!(freqs(&t), [2000.0, 1000.0]);
}

#[test]
fn another_grid_source_or_view_starts_afresh() {
    let mut t = Tracker::default();
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0)], 0.0);
    let wider = Spectrum { df: 20.0, rbw: 30.0, ..Default::default() };
    t.update(CH1, false, &wider, &[m(3000.0, -10.0)], 0.1);
    assert_eq!(freqs(&t), [3000.0]);
    t.update(WaveId::Ch(1), false, &wider, &[m(4000.0, -10.0)], 0.2);
    assert_eq!(freqs(&t), [4000.0]);
    t.update(WaveId::Ch(1), true, &wider, &[m(5000.0, -10.0)], 0.3);
    assert_eq!(freqs(&t), [5000.0]);
    // a clock that went back
    t.update(WaveId::Ch(1), true, &wider, &[m(6000.0, -10.0)], 0.1);
    assert_eq!(freqs(&t), [6000.0]);
    t.clear();
    t.update(WaveId::Ch(1), true, &wider, &[m(7000.0, -10.0)], 0.2);
    assert_eq!(freqs(&t), [7000.0]);
}

#[test]
fn rows_are_at_most_peaks_max_and_lines_without_a_value_are_left_out() {
    let mut t = Tracker::default();
    let many: Vec<Marker> = (1..=ROWS).map(|k| m(1000.0 * k as f64, -10.0 - k as f64)).collect();
    t.update(CH1, false, &grid(), &many, 0.0);
    let more: Vec<Marker> = (1..=ROWS).map(|k| m(500.0 + 1000.0 * k as f64, -10.0)).collect();
    repeat(&mut t, &more, 0.1, 0.1 + RELEASE_S, 0.1);
    assert_eq!(t.rows().count(), ROWS);
    t.tick(0.11 + 2.0 * RELEASE_S, false);
    assert_eq!(freqs(&t), more.iter().map(|m| m.f).collect::<Vec<_>>());
    t.clear();
    t.update(CH1, false, &grid(), &[m(f64::NAN, -10.0), m(0.0, -10.0), m(1000.0, f64::NEG_INFINITY)], 0.0);
    assert_eq!(t.rows().count(), 0);
}

#[test]
fn a_held_row_says_so_until_its_line_is_back() {
    let mut t = Tracker::default();
    let both = [m(1000.0, -10.0), m(2000.0, -25.0)];
    t.update(CH1, false, &grid(), &both, 0.0);
    assert!(t.rows().all(|r| !r.held));
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0)], 0.1);
    assert_eq!(t.rows().map(|r| r.held).collect::<Vec<_>>(), [false, true]);
    t.update(CH1, false, &grid(), &both, 0.2);
    assert!(t.rows().all(|r| !r.held), "back before release");
}

#[test]
fn by_level_a_marker_keeps_its_number_when_its_row_moves() {
    let mut t = Tracker::default();
    t.order(true);
    t.update(CH1, false, &grid(), &[m(2000.0, -12.0), m(1000.0, -10.0)], 0.0);
    assert_eq!(numbers(&t), [(1000.0, 1), (2000.0, 2)], "the first update numbers the rows from the top");
    // the levels cross by 2 dB: the rows change places, the markers stay with their lines
    t.update(CH1, false, &grid(), &[m(1000.0, -12.0), m(2000.0, -10.0)], 0.1);
    assert_eq!(numbers(&t), [(2000.0, 2), (1000.0, 1)]);
    // a stronger line comes up: it gets the next free number, the others keep theirs
    let three = [m(1000.0, -12.0), m(2000.0, -10.0), m(3000.0, -5.0)];
    repeat(&mut t, &three, 0.2, 0.2 + QUALIFY_S - 0.05, 0.1);
    t.update(CH1, false, &grid(), &three, 0.21 + QUALIFY_S);
    assert_eq!(numbers(&t), [(3000.0, 3), (2000.0, 2), (1000.0, 1)]);
    // line 1 goes; a new line takes its number, not a fourth one
    let two = [m(2000.0, -10.0), m(3000.0, -5.0)];
    repeat(&mut t, &two, 1.3, 1.3 + RELEASE_S + 0.15, 0.1);
    assert_eq!(numbers(&t), [(3000.0, 3), (2000.0, 2)]);
    let next = [m(2000.0, -10.0), m(3000.0, -5.0), m(4000.0, -20.0)];
    repeat(&mut t, &next, 2.5, 2.5 + QUALIFY_S - 0.05, 0.1);
    t.update(CH1, false, &grid(), &next, 2.51 + QUALIFY_S);
    assert_eq!(numbers(&t), [(3000.0, 3), (2000.0, 2), (4000.0, 1)]);
}

#[test]
fn by_frequency_the_numbers_are_the_rows_and_change_only_with_the_lines() {
    let mut t = Tracker::default();
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0), m(3000.0, -20.0)], 0.0);
    assert_eq!(numbers(&t), [(1000.0, 1), (3000.0, 2)]);
    // a line between them is seen: nothing changes while it qualifies, levels may move as they like
    let mut now = 0.1;
    while now < 0.1 + QUALIFY_S - 0.05 {
        let level = if (now * 10.0).round() as i32 % 2 == 0 { -10.0 } else { -30.0 };
        t.update(CH1, false, &grid(), &[m(1000.0, level), m(2000.0, -15.0), m(3000.0, -20.0)], now);
        assert_eq!(numbers(&t), [(1000.0, 1), (3000.0, 2)], "at {:.1} s", now);
        now += 0.1;
    }
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0), m(2000.0, -15.0), m(3000.0, -20.0)], 0.11 + QUALIFY_S);
    assert_eq!(numbers(&t), [(1000.0, 1), (2000.0, 2), (3000.0, 3)]);
    // by level the markers keep their numbers; back to frequency they are the rows again
    t.order(true);
    assert_eq!(numbers(&t), [(1000.0, 1), (2000.0, 2), (3000.0, 3)]);
    t.update(CH1, false, &grid(), &[m(1000.0, -30.0), m(2000.0, -15.0), m(3000.0, -10.0)], 1.2);
    assert_eq!(numbers(&t), [(3000.0, 3), (2000.0, 2), (1000.0, 1)]);
    t.order(false);
    assert_eq!(numbers(&t), [(1000.0, 1), (2000.0, 2), (3000.0, 3)]);
}

#[test]
fn fit_shrinks_the_rows_kept_to_the_lines_listed() {
    let mut t = Tracker::default();
    t.update(CH1, false, &grid(), &[m(1000.0, -10.0), m(2000.0, -20.0), m(3000.0, -30.0)], 0.0);
    repeat(&mut t, &[m(1000.0, -10.0), m(3000.0, -30.0)], 0.1, 0.25 + RELEASE_S, 0.1);
    assert_eq!((t.rows().count(), t.kept()), (2, 3), "the row of the line gone stays free");
    t.fit();
    assert_eq!(t.kept(), 2);
    assert_eq!(numbers(&t), [(1000.0, 1), (3000.0, 2)]);
}
