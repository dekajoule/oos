// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The columns of a picture that changed: one range, shared by every producer of columns.
//!
//! A producer of columns (the dots path, the span fold, the sparse path) reports the columns it wrote as a
//! half-open range. The ranges are merged into one [`DirtyCols`], and the consumer reads the union once. The
//! union may cover columns that did not change between two ranges; it never leaves a changed column out.
//!
//! Cost: 8 bytes per record of changed columns, held by value without allocation. A merge checks for an
//! empty range, then takes the minimum and maximum bounds (two comparisons and two stores), independent
//! of picture width. The runtime does not use this type yet, so no bytes are added to the acquisition path.

use std::ops::Range;

/// The changed columns `lo..hi` of a picture. `lo >= hi` is empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyCols {
    lo: u32,
    hi: u32,
}

impl DirtyCols {
    /// No column changed. The bounds are inverted, so a merge with any non-empty range takes that range as is.
    pub const EMPTY: DirtyCols = DirtyCols { lo: u32::MAX, hi: 0 };

    /// The columns of `cols`; an empty or reversed range gives [`EMPTY`](Self::EMPTY).
    pub fn new(cols: Range<u32>) -> DirtyCols {
        if cols.start < cols.end {
            DirtyCols { lo: cols.start, hi: cols.end }
        } else {
            DirtyCols::EMPTY
        }
    }

    pub fn is_empty(self) -> bool {
        self.lo >= self.hi
    }

    /// The covered columns, `None` when nothing changed.
    pub fn range(self) -> Option<Range<u32>> {
        (!self.is_empty()).then_some(self.lo..self.hi)
    }

    /// Takes in the columns of `other`: afterwards `self` covers both.
    pub fn merge(&mut self, other: DirtyCols) {
        if other.is_empty() {
            return;
        }
        self.lo = self.lo.min(other.lo);
        self.hi = self.hi.max(other.hi);
    }

    /// Takes in the columns of `cols`.
    pub fn add(&mut self, cols: Range<u32>) {
        self.merge(DirtyCols::new(cols));
    }

    /// Forgets all columns, after the consumer has read them.
    pub fn clear(&mut self) {
        *self = DirtyCols::EMPTY;
    }

    /// The columns of `self` inside a picture of `width` columns, `None` when none is left.
    pub fn clamped(self, width: u32) -> Option<Range<u32>> {
        let r = self.range()?;
        (r.start < width).then(|| r.start..r.end.min(width))
    }
}

impl Default for DirtyCols {
    fn default() -> DirtyCols {
        DirtyCols::EMPTY
    }
}

#[cfg(test)]
mod tests;
