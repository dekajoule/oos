// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Portable dense column geometry and row spans (ADR 0083).
//! The renderer test compares reached columns and inclusive rows on identical finite inputs.
//! Step 4 of the draw pipeline plan: the workers walk a frame's groups once for all its lanes (the kernel
//! `kernels::lane_extremes`, oos-ui `fastdraw::deposit_lanes`) with one horizontal projection, and keep capture
//! identity, calibration and refinement provenance with the result (ADR 0098).
//! Compare the complete deposit maps through `draw_frame_codes` and the pictures with `tools/compare-base.sh`
//! before replacing renderer work. Compare full-path throughput on a unit against the preceding step.
//!
//! Each record reads two bytes per assigned lane sample and, when clipped at the left, two more for the
//! first join. The last code of a range supplies the next join across any empty columns. The traversal
//! covers interleaved groups of up to `2 * stride` bytes per sample. Each nonempty column reduces its codes,
//! converts two extrema and at most one join, then projects and rounds two rows. A result for `n` reached
//! columns writes `4 * n` row bytes and, when nonempty, `(n + 1) * size_of::<usize>()` edge bytes. These
//! formulas with `n = width` bound used storage. Both vectors retain their capacities across records,
//! sized for the widest reached result so far. Additional scratch is constant.
//!
//! Step 6 of the draw pipeline plan: a band of columns is drawn on its own (`band_spans`). Its sample boundaries are
//! evaluated in global column coordinates (`Projection::column_edge`) and only then stored band-local, so bands put
//! together give the whole picture bit for bit. A band drawn with a projection shifted by its first column rounds its
//! boundaries on its own and can move a sample to the next column (ichnograph's case, `dsp/tests/dots_bands.rs`).

use std::ops::Range;

use crate::kernels::word_extremes;

mod add;
mod dots;
mod fold;

pub use add::{add_columns, add_spans, sweep_pays, Drawn};
pub use dots::deposit_dots;
pub use fold::{
    diff_span, dot_span, fold_dot_bands, fold_packed_bands, InvalidFoldGeometry, RecordBand, MAX_DIFFERENCE_RECORDS,
};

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

impl Projection {
    /// The first sample of global column `column` of a record of `count` samples: the ceiling of the inverse
    /// horizontal projection, clamped to `0..=count`. Column `c` holds the samples from `column_edge(c)` up to
    /// `column_edge(c + 1)`.
    /// The column spans of native codes take their boundaries from here, in global columns, so a band's samples are
    /// the whole picture's: `band_spans` (and `column_spans` through it) and the `spans` and `lane_spans` of the
    /// renderer's `fastdraw::whole`. The Dots walks (`deposit_dots` here; `deposit_dots_t`, `deposit_dots_band` and
    /// `whole::dots_walk` in `fastdraw`) still compute their own ceiling, as does `fastdraw::spans` on decoded volts.
    #[inline]
    pub fn column_edge(&self, column: usize, count: usize) -> usize {
        (self.sample_edge(column).ceil() as usize).min(count)
    }

    #[inline]
    fn sample_edge(&self, column: usize) -> f64 {
        self.ti + (column as f64 - self.x0) / self.x_per_sample
    }

    /// The columns of `band` (global) a record of `count` samples reaches: from the floor of its first sample's
    /// projection to the ceiling of the end of its last, within the band. None when an end is not finite.
    #[inline]
    pub fn reached(&self, count: usize, band: Range<usize>) -> Option<Range<usize>> {
        let left = (-self.ti) * self.x_per_sample + self.x0;
        let right = (count as f64 - self.ti) * self.x_per_sample + self.x0;
        if !left.is_finite() || !right.is_finite() {
            return None;
        }
        Some((left.floor() as usize).max(band.start)..(right.ceil() as usize).min(band.end))
    }
}

/// Source geometry for one reached column, in sample indices within the selected lane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnSource {
    /// Half-open range of assigned samples, after horizontal clipping.
    pub samples: Range<usize>,
    /// The sample immediately before a nonempty range, when present.
    pub join: Option<usize>,
}

/// Reusable source geometry and inclusive row bounds for consecutive columns.
/// A row pair with first > last is empty.
#[derive(Debug, Default)]
pub struct Spans {
    first_column: usize,
    rows: Vec<(i16, i16)>,
    sample_edges: Vec<usize>,
}

impl Spans {
    pub fn first_column(&self) -> usize {
        self.first_column
    }

    pub fn rows(&self) -> &[(i16, i16)] {
        &self.rows
    }

    /// One source range per row pair, in increasing column order from `first_column()`.
    /// Adjacent ranges share a boundary. Each boundary is the ceiling of the inverse horizontal projection,
    /// clamped to the lane length and zero. Empty ranges have no join. Vertical clipping preserves geometry.
    pub fn sources(&self) -> impl ExactSizeIterator<Item = ColumnSource> + '_ {
        self.sample_edges.windows(2).map(|edges| {
            let samples = edges[0]..edges[1];
            let join = if samples.is_empty() { None } else { samples.start.checked_sub(1) };
            ColumnSource { samples, join }
        })
    }

    fn clear(&mut self) {
        self.first_column = 0;
        self.rows.clear();
        self.sample_edges.clear();
    }
}

const EMPTY: (i16, i16) = (i16::MAX, i16::MIN);

/// Compute source geometry and row spans using a finite, monotone `volts` mapping over the codes, in either direction.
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
    band_spans(codes, m, 0..width, height, volts, out)
}

/// `column_spans` for the global columns `band` of the picture only (draw-pipeline plan, step 6): the same sample
/// boundaries, joins and rows as the whole picture's in those columns, with `first_column()` global. Bands that
/// partition `0..width` together give `column_spans` over the width, row pair for row pair.
pub fn band_spans(
    codes: Codes<'_>,
    m: Projection,
    band: Range<usize>,
    height: usize,
    volts: impl Fn(u16) -> f32,
    out: &mut Spans,
) -> bool {
    out.clear();
    if !valid_spans(codes, m, height) {
        return false;
    }
    let Codes { words, stride, lane } = codes;

    let count = words.len().saturating_sub(lane).div_ceil(stride);
    if count == 0 || band.is_empty() {
        return true;
    }
    let Some(Range { start: c0, end: c1 }) = m.reached(count, band) else {
        return false;
    };
    if c1 <= c0 {
        return true;
    }
    let reached = c1 - c0;
    let Some(edges) = reached.checked_add(1) else {
        return false;
    };
    if out.rows.try_reserve_exact(reached).is_err() || out.sample_edges.try_reserve_exact(edges).is_err() {
        return false;
    }

    let first = |c: usize| m.column_edge(c, count);
    let mut a = first(c0);
    out.sample_edges.push(a);
    let mut previous = None;
    for c in c0..c1 {
        let b = first(c + 1);
        out.sample_edges.push(b);
        if b <= a {
            out.rows.push(EMPTY);
            continue;
        }
        // Keep the last code for the next join, including across empty columns.
        let (lo, hi) = word_extremes(words, stride, lane, a, b - 1);
        let last = words[(b - 1) * stride + lane];
        let (x, y) = (volts(lo.min(last)), volts(hi.max(last)));
        if !x.is_finite() || !y.is_finite() {
            out.clear();
            return false;
        }
        let (mut mn, mut mx) = (x.min(y), x.max(y));
        if a > 0 {
            let join = volts(previous.unwrap_or_else(|| words[(a - 1) * stride + lane]));
            if !join.is_finite() {
                out.clear();
                return false;
            }
            mn = mn.min(join);
            mx = mx.max(join);
        }
        previous = Some(last);
        a = b;

        out.rows.push(project_rows(m, height, mn, mx));
    }
    out.first_column = c0;
    true
}

fn valid_spans(codes: Codes<'_>, m: Projection, height: usize) -> bool {
    codes.lane < codes.stride
        && (1..=i16::MAX as usize + 1).contains(&height)
        && m.ti.is_finite()
        && m.x0.is_finite()
        && m.x_per_sample.is_finite()
        && m.x_per_sample > 0.0
        && m.y_per_volt.is_finite()
        && m.y0.is_finite()
}

fn project_rows(m: Projection, height: usize, mn: f32, mx: f32) -> (i16, i16) {
    // Keep voltage conversion and row projection separate to match renderer rounding.
    let (ya, yb) = (mn * m.y_per_volt + m.y0, mx * m.y_per_volt + m.y0);
    let r0 = (ya.min(yb).round() as i32).max(0);
    let r1 = (ya.max(yb).round() as i32).min(height as i32 - 1);
    if r0 <= r1 {
        (r0 as i16, r1 as i16)
    } else {
        EMPTY
    }
}

/// Horizontal grouping of a native peak record.
#[derive(Clone, Copy, Debug)]
pub enum PeakGeometry {
    /// Two extrema from one block, in either order. The second point is the nominal centre.
    Pairs,
    /// Alternating extrema from successive blocks, each at its own sample position.
    Alternating,
}

/// Target geometry and draw mode for a peak deposit.
#[derive(Clone, Debug)]
pub struct PeakBand {
    pub columns: Range<usize>,
    pub height: usize,
    pub dots: bool,
}

/// Compute peak deposit rows over a global column band. Returns the global column of the first row span.
/// The projection is in lane points, with the origin relative to the input window. A final unpaired
/// point still belongs to its nominal pair centre. Empty columns use the same sentinel as [Spans].
/// With lines, extend disjoint spans to the nearest end of the preceding group's range.
/// The voltage mapping must be finite and monotone, in either direction. On invalid input or allocation
/// failure, return `None` with empty rows. Empty or fully clipped records return `Some(0)`.
///
/// Reads two bytes per visible lane point and at most four more per occupied column for the line join.
/// Interleaving spaces lane points by `2 * stride` bytes. Each reached column uses four reusable row bytes.
/// No decoded voltage buffer is needed.
pub fn peak_band_spans(
    codes: Codes<'_>,
    m: Projection,
    target: PeakBand,
    geometry: PeakGeometry,
    volts: impl Fn(u16) -> f32,
    rows: &mut Vec<(i16, i16)>,
) -> Option<usize> {
    rows.clear();
    let PeakBand { columns: band, height, dots } = target;
    if !valid_spans(codes, m, height) {
        return None;
    }
    let Codes { words, stride, lane } = codes;
    let count = words.len().saturating_sub(lane).div_ceil(stride);
    let step = match geometry {
        PeakGeometry::Pairs => 2,
        PeakGeometry::Alternating => 1,
    };
    let centre = step / 2;
    let groups = count.div_ceil(step);
    let column = |i| (((i * step + centre) as f64 - m.ti) * m.x_per_sample + m.x0).floor();
    let boundary = |c: usize| {
        // Forward projection owns points. An inverse edge can round across a point at an exact boundary.
        let (mut lo, mut hi) = (0, groups);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if column(mid) < c as f64 {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    };
    if band.is_empty() || groups == 0 {
        return Some(0);
    }
    if !column(0).is_finite() || !column(groups - 1).is_finite() {
        return None;
    }
    let (mut first, past) = (boundary(band.start), boundary(band.end));
    if first == past {
        return Some(0);
    }
    let first_column = column(first) as usize;
    let reached = column(past - 1) as usize - first_column + 1;
    rows.try_reserve_exact(reached).ok()?;
    rows.resize(reached, EMPTY);
    let range = |a: usize, b: usize| {
        let (lo, hi) = word_extremes(words, stride, lane, a * step, (b * step).min(count));
        let (x, y) = (volts(lo), volts(hi));
        (x.is_finite() && y.is_finite()).then(|| (x.min(y), x.max(y)))
    };
    let result = (|| {
        while first < past {
            let c = column(first) as usize;
            let mut end = first + 1;
            while end < past && column(end) as usize == c {
                end += 1;
            }
            let (mut mn, mut mx) = range(first, end)?;
            if !dots {
                // Keep the decoded renderer's inverse join even where it differs from ownership.
                let previous = (((m.sample_edge(c) - centre as f64) / step as f64).ceil() as usize)
                    .checked_sub(1)
                    .filter(|&i| i < groups);
                if let Some(i) = previous {
                    let (lo, hi) = range(i, i + 1)?;
                    mn = mn.min(hi);
                    mx = mx.max(lo);
                }
            }
            rows[c - first_column] = project_rows(m, height, mn, mx);
            first = end;
        }
        Some(first_column)
    })();
    if result.is_none() {
        rows.clear();
    }
    result
}

#[cfg(test)]
mod tests;
