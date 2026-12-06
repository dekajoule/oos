// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

#[test]
fn size_is_two_words() {
    assert_eq!(std::mem::size_of::<DirtyCols>(), 8);
}

#[test]
fn new_is_empty_and_clear_returns_to_it() {
    let mut d = DirtyCols::default();
    assert!(d.is_empty());
    assert_eq!(d.range(), None);
    d.add(3..9);
    assert_eq!(d.range(), Some(3..9));
    d.clear();
    assert_eq!(d, DirtyCols::EMPTY);
    assert_eq!(d.range(), None);
}

#[test]
fn empty_and_reversed_ranges_are_empty() {
    for (start, end) in [(0, 0), (5, 5), (9, 3), (u32::MAX, 0)] {
        assert_eq!(DirtyCols::new(Range { start, end }), DirtyCols::EMPTY);
    }
}

#[test]
fn merge_takes_the_union_in_any_order() {
    let ranges = [2..5, 8..12, 0..1, 4..9];
    let mut forward = DirtyCols::EMPTY;
    let mut backward = DirtyCols::EMPTY;
    for r in ranges.clone() {
        forward.add(r);
    }
    for r in ranges.into_iter().rev() {
        backward.add(r);
    }
    assert_eq!(forward, backward);
    assert_eq!(forward.range(), Some(0..12));
}

#[test]
fn merge_with_empty_changes_nothing() {
    let mut d = DirtyCols::new(10..20);
    d.merge(DirtyCols::EMPTY);
    assert_eq!(d.range(), Some(10..20));
    let mut e = DirtyCols::EMPTY;
    e.merge(DirtyCols::EMPTY);
    assert!(e.is_empty());
    e.merge(d);
    assert_eq!(e, d);
}

/// Every pair of ranges with bounds in `0..6`.
fn quads() -> impl Iterator<Item = (u32, u32, u32, u32)> {
    (0..6).flat_map(|a| (0..6).flat_map(move |b| (0..6).flat_map(move |c| (0..6).map(move |d| (a, b, c, d)))))
}

#[test]
fn merge_covers_every_changed_column() {
    // Every pair of small ranges: the union contains both and nothing outside their hull.
    for (a0, a1, b0, b1) in quads() {
        let mut d = DirtyCols::new(a0..a1);
        d.merge(DirtyCols::new(b0..b1));
        for c in 0..6 {
            let changed = (a0..a1).contains(&c) || (b0..b1).contains(&c);
            let covered = d.range().is_some_and(|r| r.contains(&c));
            assert!(!changed || covered, "column {c} of {a0}..{a1} and {b0}..{b1} left out");
        }
        let hull = [(a0, a1), (b0, b1)]
            .iter()
            .filter(|(s, e)| s < e)
            .fold(None, |h: Option<(u32, u32)>, &(s, e)| Some(h.map_or((s, e), |(l, u)| (l.min(s), u.max(e)))));
        assert_eq!(d.range(), hull.map(|(l, u)| l..u));
    }
}

#[test]
fn merge_is_idempotent() {
    let mut d = DirtyCols::new(4..7);
    d.add(4..7);
    assert_eq!(d.range(), Some(4..7));
}

#[test]
fn clamped_cuts_to_the_width() {
    let d = DirtyCols::new(10..30);
    assert_eq!(d.clamped(100), Some(10..30));
    assert_eq!(d.clamped(20), Some(10..20));
    assert_eq!(d.clamped(10), None);
    assert_eq!(d.clamped(0), None);
    assert_eq!(DirtyCols::EMPTY.clamped(100), None);
}

#[test]
fn extreme_bounds_do_not_overflow() {
    let mut d = DirtyCols::new(0..u32::MAX);
    d.add(u32::MAX - 1..u32::MAX);
    assert_eq!(d.range(), Some(0..u32::MAX));
}
