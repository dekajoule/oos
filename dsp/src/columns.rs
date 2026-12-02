// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Portable dense column spans (ADR 0083), based on `fastdraw::whole::{Codes, spans}`.
//! Today `ui/src/drawpipe.rs::draw_frame_codes` calls `fastdraw::deposit_codes` to compute and deposit those spans.
//! The standalone scalar reference pins the bounds before the shared column sweep combines work over the same ranges.
//! Once the pipeline can supply those ranges, runtime integration will replace the duplicated span computation.
//! The test in `fastdraw::whole::tests` compares every column bound against the renderer on identical finite inputs.
//! At integration, also compare the entire deposit map through `draw_frame_codes` before deleting the UI
//! computation, then run `tools/compare-base.sh`.
//!
//! The input occupies two bytes per word (`2 * stride` per complete group). The pass reads two bytes per visible
//! lane sample plus two for the preceding sample of each nonempty column that has one. Each nonempty column
//! calls the voltage conversion twice for its extrema and at most once for the join, then projects and rounds two
//! rows. Scratch is constant apart from the reusable output (four bytes per reached column, up to 4 * width bytes
//! of used storage). The vector retains capacity across records.

use crate::kernels::word_extremes;

/// One lane of an interleaved record in native unsigned words.
#[derive(Clone, Copy, Debug)]
pub struct Codes<'a> {
    pub words: &'a [u16],
    pub stride: usize,
    pub lane: usize,
}

/// The renderer's horizontal sample and vertical voltage projections.
#[derive(Clone, Copy, Debug)]
pub struct Projection {
    /// Sample position at the trigger.
    pub ti: f64,
    pub x_per_sample: f64,
    pub x0: f64,
    pub y_per_volt: f32,
    pub y0: f32,
}

/// Reusable inclusive row bounds for consecutive columns. A pair with first > last is empty.
#[derive(Debug, Default)]
pub struct Spans {
    first_column: usize,
    rows: Vec<(i16, i16)>,
}

impl Spans {
    pub fn first_column(&self) -> usize {
        self.first_column
    }

    pub fn rows(&self) -> &[(i16, i16)] {
        &self.rows
    }

    fn clear(&mut self) {
        self.first_column = 0;
        self.rows.clear();
    }
}

const EMPTY: (i16, i16) = (i16::MAX, i16::MIN);

/// Compute spans using a finite, monotone `volts` mapping over the codes, in either direction.
/// A partial final group counts if it contains the selected lane. Reached columns with no visible rows get
/// the empty pair. Empty input, zero width and horizontally off-screen records succeed with empty output.
/// Invalid lanes or projections and inability to reserve output storage return false and clear the output.
/// The reference deliberately rejects non-finite projections or converted voltages for the whole record.
/// The renderer can skip non-finite joins, leave columns with NaN extrema empty or clip infinities.
/// The reference also rejects heights outside 1..=32,768 so every zero-based row fits in an `i16`.
pub fn column_spans(
    codes: Codes<'_>,
    m: Projection,
    width: usize,
    height: usize,
    volts: impl Fn(u16) -> f32,
    out: &mut Spans,
) -> bool {
    out.clear();
    let Codes { words, stride, lane } = codes;
    if lane >= stride
        || !(1..=i16::MAX as usize + 1).contains(&height)
        || !m.ti.is_finite()
        || !m.x0.is_finite()
        || !m.x_per_sample.is_finite()
        || m.x_per_sample <= 0.0
        || !m.y_per_volt.is_finite()
        || !m.y0.is_finite()
    {
        return false;
    }

    let count = words.len().saturating_sub(lane).div_ceil(stride);
    if count == 0 || width == 0 {
        return true;
    }
    let left = (-m.ti) * m.x_per_sample + m.x0;
    let right = (count as f64 - m.ti) * m.x_per_sample + m.x0;
    if !left.is_finite() || !right.is_finite() {
        return false;
    }
    let c0 = left.floor() as usize;
    let c1 = (right.ceil() as usize).min(width);
    if c1 <= c0 {
        return true;
    }
    if out.rows.try_reserve_exact(c1 - c0).is_err() {
        return false;
    }

    let first = |c: usize| ((m.ti + (c as f64 - m.x0) / m.x_per_sample).ceil() as usize).min(count);
    let mut a = first(c0);
    for c in c0..c1 {
        let b = first(c + 1);
        if b <= a {
            out.rows.push(EMPTY);
            continue;
        }
        let (lo, hi) = word_extremes(words, stride, lane, a, b);
        let (x, y) = (volts(lo), volts(hi));
        if !x.is_finite() || !y.is_finite() {
            out.clear();
            return false;
        }
        let (mut mn, mut mx) = (x.min(y), x.max(y));
        if a > 0 {
            let join = volts(words[(a - 1) * stride + lane]);
            if !join.is_finite() {
                out.clear();
                return false;
            }
            mn = mn.min(join);
            mx = mx.max(join);
        }
        a = b;

        // Keep the voltage and row projections separate so each rounds as it does in the renderer.
        let (ya, yb) = (mn * m.y_per_volt + m.y0, mx * m.y_per_volt + m.y0);
        let r0 = (ya.min(yb).round() as i32).max(0);
        let r1 = (ya.max(yb).round() as i32).min(height as i32 - 1);
        out.rows.push(if r0 <= r1 { (r0 as i16, r1 as i16) } else { EMPTY });
    }
    out.first_column = c0;
    true
}

#[cfg(test)]
mod tests;
