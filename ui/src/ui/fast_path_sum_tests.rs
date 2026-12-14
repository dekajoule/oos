// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The fast path's collected frames (`Ui::fast_draw_all`: lines as differences, dots as saturating pixels) against
//! the direct saturating adds of every frame (`fast_deposit`): the map is the same however much a call puts on one
//! pixel. The other tests of the fast path are in `acquisition_tests.rs`.

use super::acquire::{fast_deposit, fast_plan, lines_groups, spans_per_column, FastPlan, FAST_WEIGHT};
use super::*;

/// Frames of a step at sample `pre` with flat stretches on both sides: the samples of a column land on one row.
fn step_frames(count: usize, n: usize, dt: f64) -> Vec<crate::board::Frame> {
    let pre = n / 2;
    (1..=count as u64)
        .map(|seq| {
            let v: Vec<f32> = (0..n).map(|k| if k < pre { -1.0 } else { 1.0 }).collect();
            crate::board::Frame {
                seq,
                dt,
                pre,
                ch: [v, Vec::new(), Vec::new(), Vec::new()],
                acq: (1.0 / dt, n),
                ..Default::default()
            }
        })
        .collect()
}

/// Channel 1's map of the fast path for `frames` with dots on or off, with the helpers and on the frame loop's
/// thread alone, each equal to the direct saturating adds and leaving nothing collected; returns that map. `dense`:
/// the frames are placed as raw samples, else as screen records.
fn fast_map(frames: &[crate::board::Frame], tdiv: f64, dots: bool, dense: bool) -> Vec<u16> {
    fast_map_in(frames, tdiv, dots, dense, AcqMode::Normal)
}

/// `fast_map` in acquisition mode `acq`.
fn fast_map_in(frames: &[crate::board::Frame], tdiv: f64, dots: bool, dense: bool, acq: AcqMode) -> Vec<u16> {
    let mut ui = Ui::new(Source::Hw { shared: Default::default(), seen: 0 });
    ui.m.acq = acq;
    ui.m.tscale = tscales().iter().position(|&x| (x as f64 - tdiv).abs() < tdiv * 1e-3).unwrap();
    ui.m.trig_level = 0.0;
    ui.m.ch[0].offset = 0.0;
    ui.m.dots = dots.into();
    assert!(ui.fast_ok());
    let (w, h) = (ui.ph.w, ui.ph.h);
    let mut want = vec![0u16; w * h];
    for f in frames {
        let f = std::sync::Arc::new(f.clone());
        let p = fast_plan(&ui.m, w, h, &f, [false; NCH]);
        match &p.plan {
            FastPlan::Raw { drawn, .. } => assert!(dense && *drawn, "a dense frame drawn from its samples"),
            FastPlan::Rec(rec) => {
                assert!(!dense, "a sparse frame drawn as its screen record");
                assert_eq!(crate::wave::Trace::record(0, &ui.m, rec).w, FAST_WEIGHT);
            }
        }
        fast_deposit(&ui.m, w, h, 0, &mut want, &f, &p.plan);
    }
    for helpers in [crate::fastdraw::helpers(), 0] {
        ui.ph.clear();
        ui.fast_draw_all(frames.to_vec(), helpers);
        let differ = ui.ph.map[0].iter().zip(&want).filter(|(a, b)| a != b).count();
        assert_eq!(differ, 0, "dots {dots} dense {dense} helpers {helpers}: pixels differ from the saturating adds");
        assert!(ui.fast.acc.iter().flatten().all(|&x| x == 0), "dots {dots} helpers {helpers}: left collected");
    }
    want
}

/// Dots of a dense flat signal: about 129 samples a column on one row, 24 frames, so over 70,000 on a pixel. Summed
/// as differences they wrapped past 65,535; the pixel saturates as with the adds one by one.
#[test]
fn dense_dots_saturate_instead_of_wrapping() {
    let map = fast_map(&step_frames(24, 125_000, 0.8e-9), 1e-5, true, true);
    assert_eq!(map.iter().max(), Some(&u16::MAX), "the case does not reach saturation");
}

/// Dots of screen records go into the same saturating pixels as the dense ones.
#[test]
fn sparse_dots_match_the_direct_adds() {
    let map = fast_map(&step_frames(24, 2_000, 0.8e-9), 1e-7, true, false);
    assert!(map.iter().any(|&x| x > FAST_WEIGHT), "no pixel took more than one dot");
}

/// Dots of min/max pairs (Peak detect below the full rate): each pair a span of rows, tall for a fast sine, into
/// the same saturating pixels.
#[test]
fn peak_pair_dots_match_the_direct_adds() {
    let (n, dt) = (62_500usize, 1.6e-9);
    let frames: Vec<crate::board::Frame> = step_frames(8, n, dt)
        .into_iter()
        .map(|mut f| {
            let seq = f.seq as f64;
            f.ch[0] =
                (0..n).map(|k| (2.0 * (k as f64 * dt * 3.1e6 * std::f64::consts::TAU + seq).sin()) as f32).collect();
            f
        })
        .collect();
    let map = fast_map_in(&frames, 1e-5, true, false, AcqMode::Peak);
    let lit = map.iter().filter(|&&x| x > 0).count();
    assert!(lit > 20 * ui_width(), "pairs drew {lit} pixels, not tall spans");
}

/// The width of the main picture of a new screen.
fn ui_width() -> usize {
    Ui::new(Source::Hw { shared: Default::default(), seen: 0 }).ph.w
}

/// Lines keep their differences: a full queue of frames (`QUEUE_MAX`, the most one call folds) stays within the
/// bound pinned next to `FAST_WEIGHT`, dense and as screen records, and equals the direct adds.
#[test]
fn lines_of_a_full_queue_stay_exact() {
    let full = crate::board::QUEUE_MAX;
    let dense = fast_map(&step_frames(full, 12_500, 0.8e-9), 1e-6, false, true);
    assert_eq!(dense.iter().max().map(|&x| x as usize), Some(full * FAST_WEIGHT as usize));
    let sparse = fast_map(&step_frames(full, 2_000, 0.8e-9), 1e-7, false, false);
    let most = sparse.iter().max().map_or(0, |&x| x as usize);
    assert!((full * FAST_WEIGHT as usize..=full * 2 * FAST_WEIGHT as usize).contains(&most), "{most}");
}

/// The groups the lines of `frames` are folded in (`lines_groups`) under the view of `fast_map`: each sums to at
/// most 65,535 on a pixel, and together they hold every frame in order.
fn groups_of(frames: &[crate::board::Frame], tdiv: f64) -> Vec<std::ops::Range<usize>> {
    let mut ui = Ui::new(Source::Hw { shared: Default::default(), seen: 0 });
    ui.m.tscale = tscales().iter().position(|&x| (x as f64 - tdiv).abs() < tdiv * 1e-3).unwrap();
    ui.m.ch[0].offset = 0.0;
    let (w, h) = (ui.ph.w, ui.ph.h);
    let placed: Vec<_> =
        frames.iter().map(|f| fast_plan(&ui.m, w, h, &std::sync::Arc::new(f.clone()), [false; NCH])).collect();
    let groups = lines_groups(&placed);
    assert_eq!(groups.first().map(|g| g.start), Some(0));
    assert_eq!(groups.last().map(|g| g.end), Some(frames.len()));
    for (g, next) in groups.iter().zip(groups.iter().skip(1)) {
        assert_eq!(g.end, next.start);
    }
    for g in &groups {
        let sum: usize = placed[g.clone()].iter().map(|p| spans_per_column(&p.plan) * FAST_WEIGHT as usize).sum();
        assert!(sum <= u16::MAX as usize, "{g:?}: {sum}");
    }
    groups
}

/// Lines of records broken by samples that are not finite: many runs a record, so a full queue is folded in several
/// groups, each exact, and the map equals the direct adds. A full queue of whole frames is one group.
#[test]
fn lines_with_gaps_fold_in_groups_that_cannot_wrap() {
    let full = crate::board::QUEUE_MAX;
    let mut frames = step_frames(full, 2_000, 0.8e-9);
    for f in &mut frames {
        for (k, x) in f.ch[0].iter_mut().enumerate() {
            if k % 40 == 7 {
                *x = f32::NAN;
            }
        }
    }
    assert!(groups_of(&frames, 1e-7).len() > 1, "the gaps did not split the queue");
    fast_map(&frames, 1e-7, false, false);
    for (n, dt, tdiv) in [(2_000, 0.8e-9, 1e-7), (12_500, 0.8e-9, 1e-6)] {
        let groups = groups_of(&step_frames(full, n, dt), tdiv);
        assert_eq!((groups.len(), groups[0].clone()), (1, 0..full), "{tdiv} s/div");
    }
}

/// More frames in one call than fit the differences (2,800 dense frames, one span a column each: 67,200 on a pixel of
/// the flat stretch): folded in two groups, the pixel saturates as with the direct adds instead of wrapping.
#[test]
fn lines_beyond_the_bound_fold_in_groups() {
    let frames = step_frames(2_800, 3_000, 0.4e-9);
    assert_eq!(groups_of(&frames, 1e-7), vec![0..2_730, 2_730..2_800]);
    let map = fast_map(&frames, 1e-7, false, true);
    assert_eq!(map.iter().max(), Some(&u16::MAX));
}
