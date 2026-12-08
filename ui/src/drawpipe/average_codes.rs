// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The software Average's frames folded from their read-out words (draw-pipeline plan, step 10): the run of a frame
//! (`average::Run`) the same, bit for bit, as decoding all of it and folding its screen record (`average_frame`), with
//! only what that fold reads taken from the words. Where a record's points are the linear interpolation of the samples
//! (in Average at any density down to half a point a sample, `wave::avg_points`), each point needs the two samples
//! around its place: their volts come from their codes as the decode makes them (`CodeLayout::volt`). The plain edge
//! trigger (`wave::edge_near`) needs the trigger source around the hardware trigger point: only that is decoded, as
//! `refine::codes_refine` does for the drawing. Every other frame (another trigger, no edge near the hardware point,
//! sparse, few samples a point) is decoded and folded by `average_frame` as before.

use super::average::Run;
use crate::board::pipe::CodeLayout;
use crate::board::Frame;
use crate::fastdraw::whole::Samples;
use crate::fastdraw::Codes;
use crate::model::*;
use crate::platform::Platform;
use oos_dsp::edges::near::{edge_near_window, near_window, EdgeSeek};
use oos_dsp::interp::linear_from;

/// Points of the Average's screen record (`average_frame`).
const POINTS: usize = 3600;

/// Fewest samples a point for which a frame is folded from its words: below, the decode of every sample in one
/// vectorised pass costs about as much as reading the two samples of each point one by one (on the host the two ways
/// cost the same at about 6 samples a point, `perf_guard_average_from_the_codes`).
pub(super) const MIN_PER_POINT: f64 = 8.0;

thread_local! {
    /// the trigger source's volts around the hardware trigger point
    static NEAR: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
thread_local! {
    /// frames folded from their words, and frames left to the decode (tests)
    pub(super) static ROUTE: std::cell::Cell<[usize; 2]> = const { std::cell::Cell::new([0; 2]) };
}

/// The frame read from `bytes` (`lay`; every field of `f` set by the board's view, its channel vectors empty) folded
/// into `run` under model `m`, the same run as `average_frame` folds of the decoded frame; false where it is not (the
/// caller decodes the frame and calls `average_frame`): fewer than `MIN_PER_POINT` samples a point, a record that is
/// not the linear interpolation of the samples, a trigger other than the plain edge, or an edge the near search does
/// not decide.
pub(super) fn fold(run: &mut Run, f: &Frame, m: &Model, bytes: &[u8], lay: &CodeLayout) -> bool {
    let window = m.time_per_div() as f64 * HDIV as f64;
    let (t_first, dt) = (m.delay as f64 - window / 2.0, window / POINTS as f64);
    let codes: [Codes; NCH] = std::array::from_fn(|c| lay.channel(bytes, c));
    let found = (dt / f.dt >= MIN_PER_POINT && linear_points(f, m, dt))
        .then(|| edge(f, m, &codes, bytes, lay, window, t_first))
        .flatten();
    #[cfg(test)]
    ROUTE.with(|r| {
        let mut n = r.get();
        n[found.is_none() as usize] += 1;
        r.set(n);
    });
    let Some(ti) = found else { return false };
    // `average_frame`'s linear branch with the trigger found: each point from the two samples around its place
    let len = std::array::from_fn(|c| if codes[c].n < 2 { 0 } else { POINTS });
    crate::wave::places(t_first, dt, f.dt, POINTS, |u| {
        let x = |c: usize, k: usize| linear_from(codes[c].n, ti + u[k], |i| at(&codes[c], i)).unwrap_or(f32::NAN);
        run.push_with(len, x, true);
    });
    true
}

/// Sample `i` of `s` in volts (`Samples::at`), from the words where they are aligned.
#[inline]
fn at(s: &Codes, i: usize) -> f32 {
    match s.words {
        Some(w) => (s.volt)(w[i * s.stride + s.word], s.affine),
        None => s.at(i),
    }
}

/// Whether `average_frame` folds frame `f` (points `dt` apart) from the linear interpolation of its samples (its
/// first branch) rather than from its screen record.
fn linear_points(f: &Frame, m: &Model, dt: f64) -> bool {
    let dense = !crate::wave::avg_points(f, m) && dt / f.dt >= 2.0;
    let linear = !f.roll && !f.scan && !f.envelope && !dense && f.dt <= 2.0 * dt;
    linear && m.acq != AcqMode::HiRes
}

/// The trigger point `wave::trigger_point` finds in the frame where it is the plain edge trigger's smoothed edge
/// (`wave::edge_near`) and the near search finds it (`oos_dsp::edges::near::edge_near_window`), read from the codes
/// (`codes`, of the read-out `bytes`) with only the source's near window decoded. None where `trigger_point` would take
/// another way (another trigger, no edge) or the whole source would have to be searched.
fn edge(
    f: &Frame,
    m: &Model,
    codes: &[Codes; NCH],
    bytes: &[u8],
    lay: &CodeLayout,
    window: f64,
    t_first: f64,
) -> Option<f64> {
    let plain = m.trig_type == TrigType::Edge && m.trig_line().is_none() && !f.roll && !f.scan;
    if !plain || f.fixed_ti.is_some() || m.trig_src >= NCH || codes[m.trig_src].n <= 1 {
        return None;
    }
    let src = &codes[m.trig_src];
    // `wave::edge_near`, with the channels' lengths and the source's samples taken from the words
    let len = codes.iter().map(|s| s.n).max().unwrap_or(0);
    let screen = (window / f.dt).ceil() as usize;
    let hyst = m.trig_hyst_div() * m.ch[m.trig_src].volts_per_div();
    let col = (window / POINTS as f64 / f.dt).floor().clamp(1.0, 256.0) as usize;
    let (rising, either) = (m.slope != Slope::Fall, m.slope == Slope::Either);
    let (first, last) = (-t_first / f.dt, len as f64 - 1.0 - (t_first + window) / f.dt);
    let fits = |t: f64| first > last || (first..=last).contains(&t);
    // `wave::sw_trig_level`: `wave::trig_mean` is 0 but with AC and LF-reject coupling
    let filtered = crate::wave::trig_filtered(m);
    let mean = if filtered { super::refine::trig_mean_codes(m, src) } else { 0.0 };
    let seek = EdgeSeek::new(m.trig_level + mean, hyst, rising, either, screen / 2, col);
    // `edge_near`'s near window: a filtered path and the raw window of a deep record search near the hardware point only
    let near_only = filtered || crate::deepmeas::deep_raw_frame(f);
    let seek = if near_only { seek.near(crate::wave::near_col(window / f.dt)) } else { seek };
    // `edge_smooth_near` on the decoded source: its near search on the near window
    let (a, b) = near_window(f.pre, src.n, seek);
    NEAR.with(|v| {
        let v = &mut *v.borrow_mut();
        (lay.volts)(bytes, lay.stride, src.word, a, b, src.affine, v);
        // decided with no edge: `edge_near` takes the hardware point where only the near window counts; elsewhere
        // (a span within the near window, which a frame of `MIN_PER_POINT` samples a point does not have)
        // `trigger_point` looks further, and the frame is left to the decode
        let found = edge_near_window(v, a, src.n, f.pre, seek, fits)?.0;
        found.or(near_only.then_some(f.pre as f64))
    })
}
