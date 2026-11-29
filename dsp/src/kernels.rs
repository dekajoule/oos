// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The kernels of the hot paths (ADR 0083): the loops that run over every sample of every frame, as functions on
//! plain slices with a described layout. Each has its portable reference here, safe Rust without a condition on the
//! target. `Kernels` is the table the pipeline calls them through; a board family fills it with faster versions for
//! its layout and takes `REFERENCE` for the rest (`..REFERENCE`). A faster version is held to its reference by a test
//! in the family's module.

/// The table of kernels. Plain function pointers: one table per board, chosen before the first frame.
#[derive(Clone, Copy)]
pub struct Kernels {
    /// `min_max`
    pub min_max: fn(&[f32]) -> (f32, f32),
    /// `word_extremes`
    pub word_extremes: WordExtremes,
}

/// The kernel `word_extremes`: (words, stride, word, a, b) to (smallest, largest).
pub type WordExtremes = fn(&[u16], usize, usize, usize, usize) -> (u16, u16);

/// Every kernel as its reference.
pub const REFERENCE: Kernels = Kernels { min_max, word_extremes };

/// Minimum and maximum of `s`, NaN skipped (`f32::min`/`max`); (inf, -inf) when empty or all NaN.
///
/// A faster version gives the same two values. Only the sign of a zero may differ (-0.0 for +0.0 or the other way),
/// because the order in which equal values meet is free; both zeros are the same voltage.
pub fn min_max(s: &[f32]) -> (f32, f32) {
    let (mut a, mut b) = (f32::INFINITY, f32::NEG_INFINITY);
    for &x in s {
        a = a.min(x);
        b = b.max(x);
    }
    (a, b)
}

/// Smallest and largest of samples `a..b` of the channel at `word` of every group of `stride` words in `w`;
/// (u16::MAX, 0) when the range is empty. Panics when a sample of the range lies outside `w`.
///
/// A faster version gives identical output.
pub fn word_extremes(w: &[u16], stride: usize, word: usize, a: usize, b: usize) -> (u16, u16) {
    let (mut lo, mut hi) = (u16::MAX, u16::MIN);
    for i in a..b {
        let x = w[i * stride + word];
        lo = lo.min(x);
        hi = hi.max(x);
    }
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn min_max_skips_nan_and_names_the_empty_case() {
        assert_eq!(min_max(&[]), (f32::INFINITY, f32::NEG_INFINITY));
        assert_eq!(min_max(&[f32::NAN; 5]), (f32::INFINITY, f32::NEG_INFINITY));
        assert_eq!(min_max(&[1.5]), (1.5, 1.5));
        assert_eq!(min_max(&[f32::NAN, -2.0, 3.0, f32::NAN, 0.5]), (-2.0, 3.0));
        assert_eq!(min_max(&[f32::MAX, f32::MIN, 0.0]), (f32::MIN, f32::MAX));
    }

    #[test]
    fn word_extremes_reads_one_word_of_every_group() {
        let w: Vec<u16> = (0..40).map(|i| [7, 100, 0, 65535][i % 4] + [0, 3, 0, 0][i % 4] * (i as u16 / 4)).collect();
        assert_eq!(word_extremes(&w, 4, 0, 0, 10), (7, 7));
        assert_eq!(word_extremes(&w, 4, 1, 2, 10), (106, 127));
        assert_eq!(word_extremes(&w, 4, 2, 0, 10), (0, 0));
        assert_eq!(word_extremes(&w, 4, 3, 9, 10), (65535, 65535));
        assert_eq!(word_extremes(&w, 1, 0, 0, 40), (0, 65535));
        assert_eq!(word_extremes(&w, 2, 1, 0, 20), (100, 65535));
        assert_eq!(word_extremes(&w, 4, 0, 5, 5), (u16::MAX, 0));
    }

    #[test]
    fn the_reference_table_holds_the_references() {
        assert_eq!((REFERENCE.min_max)(&[2.0, -1.0]), (-1.0, 2.0));
        assert_eq!((REFERENCE.word_extremes)(&[4, 9, 2], 1, 0, 0, 3), (2, 9));
    }
}
