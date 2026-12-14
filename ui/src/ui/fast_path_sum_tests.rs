// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The fast path's collected frames (`Ui::fast_draw_all`: differences folded in groups that cannot wrap, the dots of
//! dense frames as saturating pixels) against the direct saturating adds of every frame (`fast_deposit`): the map is
//! the same however much a call puts on one pixel. The other tests of the fast path are in `acquisition_tests.rs`.

use super::acquire::{diff_groups, fast_deposit, fast_plan, FastFrame, FastPlan};
use super::*;
use crate::fastdraw::FAST_WEIGHT;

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

/// A screen with channel 1 at `tdiv`, dots on or off, in acquisition mode `acq`, on the fast path.
fn screen(tdiv: f64, dots: bool, acq: AcqMode) -> Ui {
    let mut ui = Ui::new(Source::Hw { shared: Default::default(), seen: 0 });
    ui.m.acq = acq;
    ui.m.tscale = tscales().iter().position(|&x| (x as f64 - tdiv).abs() < tdiv * 1e-3).unwrap();
    ui.m.trig_level = 0.0;
    ui.m.ch[0].offset = 0.0;
    ui.m.dots = dots.into();
    assert!(ui.fast_ok());
    ui
}

/// The frames placed on `ui`'s picture.
fn placed(ui: &Ui, frames: &[crate::board::Frame]) -> Vec<FastFrame> {
    let f = |f: &crate::board::Frame| fast_plan(&ui.m, ui.ph.w, ui.ph.h, &std::sync::Arc::new(f.clone()), [false; NCH]);
    frames.iter().map(f).collect()
}

/// Channel 1's map of the fast path for `frames` with dots on or off, with the helpers and on the frame loop's
/// thread alone, each equal to the direct saturating adds and leaving nothing collected; returns that map. `dense`:
/// the frames are placed as raw samples, else as screen records.
fn fast_map(frames: &[crate::board::Frame], tdiv: f64, dots: bool, dense: bool) -> Vec<u16> {
    fast_map_in(frames, tdiv, dots, Some(dense), AcqMode::Normal)
}

/// `fast_map` in acquisition mode `acq`; `dense` None: frames of both kinds.
fn fast_map_in(frames: &[crate::board::Frame], tdiv: f64, dots: bool, dense: Option<bool>, acq: AcqMode) -> Vec<u16> {
    let mut ui = screen(tdiv, dots, acq);
    let (w, h) = (ui.ph.w, ui.ph.h);
    let mut want = vec![0u16; w * h];
    for (f, p) in frames.iter().zip(placed(&ui, frames)) {
        match &p.plan {
            FastPlan::Raw { drawn, .. } => {
                assert!(dense != Some(false) && *drawn, "a dense frame drawn from its samples")
            }
            FastPlan::Rec(rec) => {
                assert!(dense != Some(true), "a sparse frame drawn as its screen record");
                assert_eq!(crate::wave::Trace::record(0, &ui.m, rec).w, FAST_WEIGHT);
            }
        }
        fast_deposit(&ui.m, w, h, 0, &mut want, f, &p.plan);
    }
    for helpers in [crate::fastdraw::helpers(), 0] {
        ui.ph.clear();
        ui.fast_draw_all(frames.to_vec(), helpers);
        let differ = ui.ph.map[0].iter().zip(&want).filter(|(a, b)| a != b).count();
        assert_eq!(differ, 0, "dots {dots} dense {dense:?} helpers {helpers}: pixels differ from the saturating adds");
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

/// Dots of screen records stay differences, a full queue in one group, and equal the direct adds.
#[test]
fn sparse_dots_match_the_direct_adds() {
    let full = crate::board::QUEUE_MAX;
    let frames = step_frames(full, 2_000, 0.8e-9);
    let groups = diff_groups(&placed(&screen(1e-7, true, AcqMode::Normal), &frames)).expect("dots as differences");
    assert_eq!((groups.len(), groups[0].clone()), (1, 0..full));
    let map = fast_map(&frames, 1e-7, true, false);
    assert!(map.iter().any(|&x| x > FAST_WEIGHT), "no pixel took more than one dot");
}

/// Frames of a fast sine (`count` of `n` samples `dt` apart): tall min/max pairs in Peak detect.
fn sine_frames(count: usize, n: usize, dt: f64) -> Vec<crate::board::Frame> {
    let mut frames = step_frames(count, n, dt);
    for f in &mut frames {
        let seq = f.seq as f64;
        f.ch[0] = (0..n).map(|k| (2.0 * (k as f64 * dt * 3.1e6 * std::f64::consts::TAU + seq).sin()) as f32).collect();
    }
    frames
}

/// Dots of min/max pairs (Peak detect below the full rate): each pair a span of rows, tall for a fast sine, as two
/// differences like a line, a full queue in one group; the map equals the direct adds.
#[test]
fn peak_pair_dots_match_the_direct_adds() {
    let full = crate::board::QUEUE_MAX;
    let frames = sine_frames(full, 6_250, 1.6e-9);
    let groups = diff_groups(&placed(&screen(1e-6, true, AcqMode::Peak), &frames)).expect("pairs as differences");
    assert_eq!((groups.len(), groups[0].clone()), (1, 0..full));
    let map = fast_map_in(&frames, 1e-6, true, Some(false), AcqMode::Peak);
    let lit = map.iter().filter(|&&x| x > 0).count();
    assert!(lit > 20 * screen(1e-6, true, AcqMode::Peak).ph.w, "pairs drew {lit} pixels, not tall spans");
}

/// A call with dense dots and screen records together (frames of two rates): all of it as saturating pixels.
#[test]
fn dense_dots_among_records_collect_pixels() {
    let mut frames = step_frames(24, 125_000, 0.8e-9);
    frames.extend(step_frames(4, 200, 1e-7));
    let ui = screen(1e-5, true, AcqMode::Normal);
    let kinds: Vec<bool> = placed(&ui, &frames).iter().map(|p| matches!(p.plan, FastPlan::Rec(_))).collect();
    assert!(kinds.contains(&true) && kinds.contains(&false), "{kinds:?}");
    assert_eq!(diff_groups(&placed(&ui, &frames)), None);
    let map = fast_map_in(&frames, 1e-5, true, None, AcqMode::Normal);
    assert_eq!(map.iter().max(), Some(&u16::MAX));
}

/// A picture one column wide: a screen record has no bound there (`diff_groups`), so a call with dense frames of
/// lines and an envelope frame collects pixels, the lines' spans too, and equals the direct adds.
#[test]
fn one_column_call_with_lines_and_a_record_collects_pixels() {
    let mut ui = screen(1e-6, false, AcqMode::Normal);
    let h = ui.ph.h;
    ui.ph = crate::wave::Phosphor::new(1, h);
    let mut frames = step_frames(4, 12_500, 0.8e-9);
    frames.push(crate::board::Frame { envelope: true, ..step_frames(1, 12_500, 0.8e-9).remove(0) });
    let placed = placed(&ui, &frames);
    assert!(matches!(placed[0].plan, FastPlan::Raw { drawn: true, .. }) && matches!(placed[4].plan, FastPlan::Rec(_)));
    assert_eq!(diff_groups(&placed), None);
    let mut want = vec![0u16; h];
    for (f, p) in frames.iter().zip(&placed) {
        fast_deposit(&ui.m, 1, h, 0, &mut want, f, &p.plan);
    }
    assert!(want.iter().any(|&x| x > 2 * FAST_WEIGHT));
    for helpers in [crate::fastdraw::helpers(), 0] {
        ui.ph.clear();
        ui.fast_draw_all(frames.clone(), helpers);
        assert_eq!(ui.ph.map[0], want, "helpers {helpers}");
        assert!(ui.fast.acc.iter().flatten().all(|&x| x == 0));
    }
}

/// The bound a screen record states (`FastFrame::per_column`) holds for what `wave::trace_columns` puts on a column,
/// lines and dots, points and min/max pairs, records with gaps, pictures of many widths; the most a column took is
/// the bound but its slack, and a record of a picture one column wide is collected as pixels (`diff_groups`).
#[test]
fn records_put_no_more_than_their_bound_on_a_column() {
    let mut gaps = step_frames(2, 200, 1e-8);
    for f in &mut gaps {
        for (k, x) in f.ch[0].iter_mut().enumerate() {
            if k % 3 == 1 {
                *x = f32::NAN;
            }
        }
    }
    let cases = [
        (AcqMode::Peak, 1e-6, sine_frames(2, 6_250, 1.6e-9)),
        (AcqMode::Normal, 1e-7, step_frames(2, 200, 1e-8)),
        (AcqMode::Normal, 1e-7, gaps),
    ];
    let mut closest = usize::MAX;
    for (acq, tdiv, frames) in cases {
        for dots in [false, true] {
            let ui = screen(tdiv, dots, acq);
            for w in (1..=80).chain([301, ui.ph.w]) {
                for f in &frames {
                    let p = fast_plan(&ui.m, w, ui.ph.h, &std::sync::Arc::new(f.clone()), [false; NCH]);
                    let FastPlan::Rec(rec) = &p.plan else { continue };
                    let mut puts = vec![0usize; w];
                    let trace = crate::wave::Trace::record(0, &ui.m, rec);
                    crate::wave::trace_columns(w, ui.ph.h, &trace, (0, w as i32), |x, _, _, _| puts[x as usize] += 1);
                    let (most, bound) = (puts.iter().max().copied().unwrap_or(0), p.per_column.unwrap());
                    assert!(most <= bound, "{acq:?} dots {dots} width {w}: {most} > {bound}");
                    closest = closest.min(bound - most);
                    let fits = bound * FAST_WEIGHT as usize <= u16::MAX as usize;
                    assert_eq!(diff_groups(std::slice::from_ref(&p)).is_some(), fits, "width {w}");
                    assert_eq!(fits, w > 1, "width {w}");
                }
            }
        }
    }
    // reached up to the two of the slack: one for rounding, one for a pair or run crossing in from the left
    assert_eq!(closest, 2);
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

/// The groups the lines of `frames` are folded in (`diff_groups`) under the view of `fast_map`: each sums to at
/// most 65,535 on a pixel, and together they hold every frame in order.
fn groups_of(frames: &[crate::board::Frame], tdiv: f64) -> Vec<std::ops::Range<usize>> {
    let placed = placed(&screen(tdiv, false, AcqMode::Normal), frames);
    let groups = diff_groups(&placed).expect("lines as differences");
    assert_eq!(groups.first().map(|g| g.start), Some(0));
    assert_eq!(groups.last().map(|g| g.end), Some(frames.len()));
    for (g, next) in groups.iter().zip(groups.iter().skip(1)) {
        assert_eq!(g.end, next.start);
    }
    for g in &groups {
        let sum: usize = placed[g.clone()].iter().map(|p| p.per_column.unwrap() * FAST_WEIGHT as usize).sum();
        assert!(sum <= u16::MAX as usize, "{g:?}: {sum}");
    }
    groups
}

/// Lines of records broken by samples that are not finite (many runs a record) equal the direct adds, and a full
/// queue stays one group, dense and as records.
#[test]
fn lines_with_gaps_match_the_direct_adds() {
    let full = crate::board::QUEUE_MAX;
    let mut frames = step_frames(full, 2_000, 0.8e-9);
    for f in &mut frames {
        for (k, x) in f.ch[0].iter_mut().enumerate() {
            if k % 40 == 7 {
                *x = f32::NAN;
            }
        }
    }
    assert_eq!(groups_of(&frames, 1e-7).len(), 1);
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
