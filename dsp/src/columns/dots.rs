// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Portable Dots placement from native codes into a saturating plane (ADR 0083).

use super::{Codes, Projection};
use crate::codes::{volt, Scale};

/// Deposit one weighted dot per visible native sample into a row-major `width * height` plane.
/// Each dot saturates its cell at `u16::MAX`. Samples outside the plane and non-finite rows are skipped.
/// A partial final interleave group contributes when it contains the selected lane.
/// Returns false without writing for an invalid lane, plane size or projection. Empty planes and
/// empty or horizontally clipped records succeed without writing.
///
/// Per record, each reached sample reads one two-byte code and each visible dot reads and writes one
/// two-byte cell. The horizontal projection is evaluated at column boundaries. Scratch is constant.
pub fn deposit_dots(
    codes: Codes<'_>,
    m: Projection,
    scale: Scale,
    width: usize,
    height: usize,
    weight: u16,
    plane: &mut [u16],
) -> bool {
    let Codes { words, stride, lane } = codes;
    if lane >= stride
        || width.checked_mul(height) != Some(plane.len())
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
    if count == 0 || plane.is_empty() {
        return true;
    }
    let left = (-m.ti) * m.x_per_sample + m.x0;
    let right = (count as f64 - m.ti) * m.x_per_sample + m.x0;
    if !left.is_finite() || !right.is_finite() {
        return false;
    }
    let first_column = left.floor() as usize;
    let last_column = (right.ceil() as usize).min(width);
    let first = |c: usize| ((m.ti + (c as f64 - m.x0) / m.x_per_sample).ceil() as usize).min(count);
    let mut a = first(first_column);
    for c in first_column..last_column {
        let b = first(c + 1);
        if a == b {
            continue;
        }
        // Both endpoints are present, including when the last interleave group is short.
        for &code in words[a * stride + lane..=(b - 1) * stride + lane].iter().step_by(stride) {
            // Keep the conversion and projection separate to match the renderer at half rows.
            let row = (volt(code, scale) * m.y_per_volt + m.y0).round();
            if row >= 0.0 && row < height as f32 {
                let cell = &mut plane[row as usize * width + c];
                *cell = cell.saturating_add(weight);
            }
        }
        a = b;
    }
    true
}

#[cfg(test)]
mod tests;
