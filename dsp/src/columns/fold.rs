// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Portable reference for the renderer's packed-band fold (ADR 0083).
//!
//! For width W and D dirty rows, a nonempty fold reads and clears 2 * W * (D + 1)
//! bytes of differences, including the closing row. It reads and writes at most
//! 2 * W * D bytes each in the map. The first dirty row of each band holds the
//! running sums in place, with repeated reads and writes during the sweep. No
//! additional buffer is needed.

use std::ops::Range;

/// The plane lengths or band width do not match the specified geometry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidFoldGeometry;

/// Collect an inclusive span in one band, using its actual width (including for the last band).
///
/// The caller supplies a band with a closing row, a column within the band, and
/// ordered bounds with room for the closing difference at `last + 1`.
#[inline(always)]
pub fn diff_span(band: &mut [u16], width: usize, column: usize, first: usize, last: usize, weight: u16) {
    let open = first * width + column;
    let close = (last + 1) * width + column;
    band[open] = band[open].wrapping_add(weight);
    band[close] = band[close].wrapping_sub(weight);
}

/// Add `weight` to the pixels `first..=last` of one column in a band of saturating pixels (`fold_dot_bands`), the
/// Dots counterpart of `diff_span` in the same packed layout. Every add saturates on its own, so a pixel takes any
/// number of dots and ends at `u16::MAX` at most, as the direct adds of the same dots.
#[inline(always)]
pub fn dot_span(band: &mut [u16], width: usize, column: usize, first: usize, last: usize, weight: u16) {
    for row in first..=last {
        let cell = &mut band[row * width + column];
        *cell = cell.saturating_add(weight);
    }
}

/// At most this many unit-count records may be pending in a signed difference plane.
pub const MAX_DIFFERENCE_RECORDS: usize = i16::MAX as usize;

/// A band of unit-count Lines differences, with its own record grant and destination.
///
/// Both buffers are band-local, row-major; differences have one extra closing row.
/// The u16 storage contains signed i16 differences in two's complement. A deposit
/// adds one span per column, so every entry and every prefix is bounded by the
/// pending record count. Weight is applied only during the fold. Never clamp
/// individual endpoints: doing so can destroy cancellation at a later row.
///
/// The caller owns the buffers and folds before releasing the band. No allocation
/// occurs. A normal deposit reads four span bytes per reached column and reads and
/// writes four difference bytes each per nonempty column (two 16-bit endpoints).
/// At the grant boundary the pending dirty rows are folded before admitting the
/// next record; the returned saturation count records that grant exhaustion.
pub struct RecordBand<'a> {
    map: &'a mut [u16],
    differences: &'a mut [u16],
    width: usize,
    height: usize,
    weight: u16,
    pending: usize,
    dirty: Range<usize>,
}

impl<'a> RecordBand<'a> {
    /// Start with an empty difference plane, retaining the existing map pixels.
    pub fn new(
        map: &'a mut [u16],
        differences: &'a mut [u16],
        width: usize,
        weight: u16,
    ) -> Result<Self, InvalidFoldGeometry> {
        if width == 0 || !map.len().is_multiple_of(width) || map.len().checked_add(width) != Some(differences.len()) {
            return Err(InvalidFoldGeometry);
        }
        let height = map.len() / width;
        differences.fill(0);
        Ok(Self { map, differences, width, height, weight, pending: 0, dirty: height..0 })
    }

    /// Deposit one record's consecutive band-local columns. Empty row pairs are
    /// skipped. Nonempty pairs must lie within the band height.
    /// Returns 1 if the pending-record grant was exhausted, otherwise 0.
    /// A full grant is folded before accepting the next record, even when this
    /// particular span would not overflow an endpoint. Thus no record is lost.
    pub fn deposit(&mut self, first_column: usize, rows: &[(i16, i16)]) -> usize {
        assert!(first_column <= self.width && rows.len() <= self.width - first_column);
        let saturated = usize::from(self.pending == MAX_DIFFERENCE_RECORDS);
        if saturated != 0 {
            self.fold();
        }
        for (column, &(first, last)) in (first_column..).zip(rows) {
            if first <= last {
                assert!(first >= 0 && (last as usize) < self.height);
                let (first, last) = (first as usize, last as usize);
                diff_span(self.differences, self.width, column, first, last, 1);
                self.dirty.start = self.dirty.start.min(first);
                self.dirty.end = self.dirty.end.max(last + 1);
            }
        }
        self.pending += 1;
        saturated
    }

    /// Apply pending records with saturating pixel adds and reset the grant.
    pub fn fold(&mut self) {
        if self.dirty.start < self.dirty.end {
            fold_band(
                self.map,
                self.differences,
                self.width,
                self.height,
                self.width,
                0,
                self.dirty.clone(),
                self.weight,
            );
        }
        self.pending = 0;
        self.dirty = self.height..0;
    }
}

/// Fold packed differences into a row-major map with saturating pixel adds.
///
/// Each band stores `height + 1` rows at its actual width. The map and accumulator
/// must have exactly `width * height` and `width * (height + 1)` entries respectively.
/// `rows` is the half-open dirty range, clamped to the map. All collected spans must be
/// contained in that range and their combined weight at any pixel must fit in a
/// `u16`. These collection invariants allow wrapping differences to reconstruct
/// the exact weight, clear the whole accumulator and leave a second fold inert.
/// An untouched or reversed range is empty after clamping; the closing row is
/// still cleared when both bounds clamp to the bottom. Invalid buffer geometry
/// leaves both buffers untouched.
pub fn fold_packed_bands(
    map: &mut [u16],
    acc: &mut [u16],
    width: usize,
    height: usize,
    band_cols: usize,
    rows: Range<usize>,
) -> Result<(), InvalidFoldGeometry> {
    let Some((extended_height, band_cols, rows)) = packed_geometry(map, acc, width, height, band_cols, rows)? else {
        return Ok(());
    };
    for (band_index, band) in acc.chunks_mut(band_cols * extended_height).enumerate() {
        let column = band_index * band_cols;
        let band_width = band.len() / extended_height;
        fold_band(map, band, width, height, band_width, column, rows.clone(), 1);
    }
    Ok(())
}

/// Add bands of saturating pixels (`dot_span`) into a row-major map with saturating adds, and clear them.
///
/// The layout, the geometry and the dirty range are those of `fold_packed_bands`; the closing row is not used. The
/// entries are pixels, not differences: no prefix sum runs across them, so nothing can wrap, however many dots one
/// pixel collected, and the map ends as with the direct saturating adds of every dot (all weights are positive). Only
/// the rows of `rows` are added and cleared; the dots must lie within them. A row with no dot in a band passes the
/// map by. Invalid buffer geometry leaves both buffers untouched.
pub fn fold_dot_bands(
    map: &mut [u16],
    acc: &mut [u16],
    width: usize,
    height: usize,
    band_cols: usize,
    rows: Range<usize>,
) -> Result<(), InvalidFoldGeometry> {
    let Some((extended_height, band_cols, rows)) = packed_geometry(map, acc, width, height, band_cols, rows)? else {
        return Ok(());
    };
    for (band_index, band) in acc.chunks_mut(band_cols * extended_height).enumerate() {
        let column = band_index * band_cols;
        let band_width = band.len() / extended_height;
        for row in rows.clone() {
            let offset = row * width + column;
            let cells = &mut band[row * band_width..(row + 1) * band_width];
            if cells.iter().all(|&cell| cell == 0) {
                continue;
            }
            for (pixel, cell) in map[offset..offset + band_width].iter_mut().zip(cells) {
                *pixel = pixel.saturating_add(std::mem::take(cell));
            }
        }
    }
    Ok(())
}

/// The checks of both folds: the rows of a band with its closing row, the band width within the map, and the dirty
/// range clamped to the map; None for an empty range or an empty map.
fn packed_geometry(
    map: &[u16],
    acc: &[u16],
    width: usize,
    height: usize,
    band_cols: usize,
    rows: Range<usize>,
) -> Result<Option<(usize, usize, Range<usize>)>, InvalidFoldGeometry> {
    let extended_height = height.checked_add(1).ok_or(InvalidFoldGeometry)?;
    if band_cols == 0
        || width.checked_mul(height) != Some(map.len())
        || width.checked_mul(extended_height) != Some(acc.len())
    {
        return Err(InvalidFoldGeometry);
    }
    let start = rows.start.min(height);
    let end = rows.end.min(height);
    if start > end || width == 0 {
        return Ok(None);
    }
    Ok(Some((extended_height, band_cols.min(width), start..end)))
}

/// The fold loop of both callers. Always inlined, so `fold_packed_bands` (the Lines fold of every picture) gets
/// its constant `scale` of one and keeps its plain saturating add; as a call of its own, the loop multiplied and
/// checked each pixel at run time on the aarch64 target.
#[inline(always)]
fn fold_band(
    map: &mut [u16],
    band: &mut [u16],
    width: usize,
    height: usize,
    band_width: usize,
    column: usize,
    rows: Range<usize>,
    scale: u16,
) {
    let (run, rest) = band[rows.start * band_width..(rows.end + 1) * band_width].split_at_mut(band_width);
    let mut following = rest.chunks_exact_mut(band_width);
    for row in rows.start..=rows.end {
        if row < height && run.iter().any(|&weight| weight != 0) {
            let offset = row * width + column;
            for (pixel, &weight) in map[offset..offset + band_width].iter_mut().zip(run.iter()) {
                *pixel = pixel.saturating_add(weight.saturating_mul(scale));
            }
        }
        if let Some(next) = following.next() {
            for (sum, diff) in run.iter_mut().zip(next) {
                *sum = sum.wrapping_add(std::mem::take(diff));
            }
        }
    }
    run.fill(0);
}

#[cfg(test)]
mod tests;
