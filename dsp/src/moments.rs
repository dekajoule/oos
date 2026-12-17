// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Moments of a measured window in native codes (ADR 0083): count, extremes, sum and sum of squares of one lane's
//! codes, exact integers, in one pass with no decoded copy. Moments of adjacent windows merge to those of the joined
//! window. `Moments::values` turns them into volts through the channel's affine decode. This is the portable reference.
//!
//! Against the float route (every sample through `volt`, then f64 sums over 8 lanes; the standard deviation from
//! one pass or two), for finite scales and volts: the extremes are equal. With `A` the largest `|code - zero| *
//! |per_code|` of the window, `B = A + |offset|`, `u = f32::EPSILON / 2`, `e = u * (A + B + u * A)` (the two roundings
//! of `volt`) and `k = ceil(count / 8) + 26`, mean and RMS differ by at most `e + 2 * B * k * f64::EPSILON`, the
//! standard deviation by at most `e + 64 * B * k * f64::EPSILON`. `dsp/tests/code_moments.rs` holds this.

use crate::codes::{volt, Lane, Scale};
use std::ops::Range;

/// Samples summed in narrow integers before they are widened: `BLOCK * u16::MAX` fits a u32.
const BLOCK: usize = 1 << 16;

/// Moments of a window of codes. Exact up to 2^48 samples, beyond any record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moments {
    pub count: u64,
    /// the smallest code; `u16::MAX` in an empty window
    pub min: u16,
    /// the largest code; 0 in an empty window
    pub max: u16,
    pub sum: u64,
    pub squares: u128,
}

/// A window's values in volts. `std` is over all samples (not `count - 1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Values {
    pub min: f32,
    pub max: f32,
    pub mean: f64,
    pub rms: f64,
    pub std: f64,
}

impl Default for Moments {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl Moments {
    pub const EMPTY: Self = Self { count: 0, min: u16::MAX, max: 0, sum: 0, squares: 0 };

    /// Moments of samples `r` of `lane` in the record `bytes`; `r` lies within `0..lane.len(bytes)`.
    pub fn of(bytes: &[u8], lane: Lane, r: Range<usize>) -> Self {
        // the group size as a constant keeps the loop over whole groups vectorised
        match (lane.stride, lane.word < lane.stride) {
            (1, true) => of_groups::<2>(bytes, lane, r),
            (2, true) => of_groups::<4>(bytes, lane, r),
            (3, true) => of_groups::<6>(bytes, lane, r),
            (4, true) => of_groups::<8>(bytes, lane, r),
            _ => of_indices(bytes, lane, r),
        }
    }

    /// Moments of this window and `other` joined.
    #[must_use]
    pub fn merge(&self, other: &Self) -> Self {
        Self {
            count: self.count + other.count,
            min: self.min.min(other.min),
            max: self.max.max(other.max),
            sum: self.sum + other.sum,
            squares: self.squares + other.squares,
        }
    }

    /// The values in volts; None for an empty window or a scale that gives no finite result.
    pub fn values(&self, s: Scale) -> Option<Values> {
        if self.count == 0 {
            return None;
        }
        let per_code = f64::from(s.per_code);
        let n = self.count as f64;
        // exact integers up to here: the offset cancels nothing in the variance
        let centred = i128::from(self.sum) - i128::from(s.zero) * i128::from(self.count);
        let spread = u128::from(self.count) * self.squares - u128::from(self.sum).pow(2);
        let mean = centred as f64 / n * per_code - f64::from(s.offset);
        let std = (spread as f64).sqrt() / n * per_code.abs();
        let rms = (mean * mean + std * std).sqrt();
        let (a, b) = (volt(self.min, s), volt(self.max, s));
        let (min, max) = if s.per_code < 0.0 { (b, a) } else { (a, b) };
        (rms.is_finite() && min.is_finite() && max.is_finite()).then_some(Values { min, max, mean, rms, std })
    }
}

/// `Moments` of at most `BLOCK` codes.
fn of_block(codes: impl ExactSizeIterator<Item = u16>) -> Moments {
    let count = codes.len() as u64;
    let (mut min, mut max, mut sum, mut squares) = (u16::MAX, 0, 0u32, 0u64);
    for x in codes {
        min = min.min(x);
        max = max.max(x);
        sum += u32::from(x);
        squares += u64::from(u32::from(x) * u32::from(x));
    }
    Moments { count, min, max, sum: u64::from(sum), squares: u128::from(squares) }
}

/// `Moments::of` by sample index: any lane.
fn of_indices(bytes: &[u8], lane: Lane, r: Range<usize>) -> Moments {
    r.clone().step_by(BLOCK).fold(Moments::EMPTY, |m, a| {
        let b = r.end.min(a.saturating_add(BLOCK));
        m.merge(&of_block((a..b).map(|i| lane.code(bytes, i))))
    })
}

/// `Moments::of` with groups of `G` bytes (`lane.stride` words): the samples in whole groups, then the one a short last
/// group holds.
fn of_groups<const G: usize>(bytes: &[u8], lane: Lane, r: Range<usize>) -> Moments {
    let j = 2 * lane.word;
    let (groups, _) = bytes.get(r.start * G..).unwrap_or_default().as_chunks::<G>();
    let whole = groups.len().min(r.len());
    groups[..whole]
        .chunks(BLOCK)
        .map(|b| of_block(b.iter().map(|g| u16::from_le_bytes([g[j], g[j + 1]]))))
        .fold(of_indices(bytes, lane, r.start + whole..r.end), |m, b| m.merge(&b))
}
