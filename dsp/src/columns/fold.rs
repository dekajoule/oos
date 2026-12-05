// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Portable reference for the renderer's packed-band fold (ADR 0083). The renderer
//! keeps its copy until routing and removal are done together in a later change.
//!
//! For width W and D dirty rows, a nonempty fold reads and clears 2 * W * (D + 1)
//! bytes of differences, including the closing row. It reads and writes at most
//! 2 * W * D bytes each in the map. The first dirty row of each band holds the
//! running sums in place, with repeated reads and writes during the sweep. No
//! additional buffer is needed.

use std::ops::Range;

/// The plane lengths, band width, or dirty rows do not match the specified geometry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidFoldGeometry;

/// Collect an inclusive span in one band, using its actual width (including for the last band).
///
/// The caller supplies a band with a closing row, a column within the band, and
/// ordered bounds with room for the closing difference at `last + 1`.
pub fn diff_span(band: &mut [u16], width: usize, column: usize, first: usize, last: usize, weight: u16) {
    let open = first * width + column;
    let close = (last + 1) * width + column;
    band[open] = band[open].wrapping_add(weight);
    band[close] = band[close].wrapping_sub(weight);
}

/// Fold packed differences into a row-major map with saturating pixel adds.
///
/// Each band stores `height + 1` rows at its actual width. The map and accumulator
/// must have exactly `width * height` and `width * (height + 1)` entries respectively.
/// `rows` is the half-open dirty range inside the map. All collected spans must be
/// contained in that range and their combined weight at any pixel must fit in a
/// `u16`. These collection invariants allow wrapping differences to reconstruct
/// the exact weight, clear the whole accumulator and leave a second fold inert.
/// An empty range is a no-op. Invalid geometry leaves both buffers untouched.
pub fn fold_packed_bands(
    map: &mut [u16],
    acc: &mut [u16],
    width: usize,
    height: usize,
    band_cols: usize,
    rows: Range<usize>,
) -> Result<(), InvalidFoldGeometry> {
    let extended_height = height.checked_add(1).ok_or(InvalidFoldGeometry)?;
    if band_cols == 0
        || rows.start > rows.end
        || rows.end > height
        || width.checked_mul(height) != Some(map.len())
        || width.checked_mul(extended_height) != Some(acc.len())
    {
        return Err(InvalidFoldGeometry);
    }
    if rows.is_empty() || width == 0 {
        return Ok(());
    }

    let band_cols = band_cols.min(width);
    for (band_index, band) in acc.chunks_mut(band_cols * extended_height).enumerate() {
        let column = band_index * band_cols;
        let band_width = band.len() / extended_height;
        let (run, rest) = band[rows.start * band_width..(rows.end + 1) * band_width].split_at_mut(band_width);
        for (row, next) in rows.clone().zip(rest.chunks_exact_mut(band_width)) {
            if run.iter().any(|&weight| weight != 0) {
                let offset = row * width + column;
                for (pixel, &weight) in map[offset..offset + band_width].iter_mut().zip(run.iter()) {
                    *pixel = pixel.saturating_add(weight);
                }
            }
            for (sum, diff) in run.iter_mut().zip(next) {
                *sum = sum.wrapping_add(std::mem::take(diff));
            }
        }
        run.fill(0);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
