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
    /// `lane_extremes`
    pub lane_extremes: LaneExtremes,
    /// `average`
    pub average: fn(&mut [f32], &[f32], f32),
}

/// The kernel `word_extremes`: (words, stride, word, a, b) to (smallest, largest).
pub type WordExtremes = fn(&[u16], usize, usize, usize, usize) -> (u16, u16);

/// The kernel `lane_extremes`: (words, stride, a, b, lo, hi).
pub type LaneExtremes = fn(&[u16], usize, usize, usize, &mut [u16], &mut [u16]);

/// Every kernel as its reference.
pub const REFERENCE: Kernels = Kernels { min_max, word_extremes, lane_extremes, average };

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

/// `word_extremes` of every word of the groups `a..b` at once (one pass over the groups for all channels of an
/// interleaved record): `lo[k]` and `hi[k]` the smallest and largest word `k` of the groups `a..b` of `stride` words in
/// `w`, for each `k` below `stride`; (u16::MAX, 0) when the range is empty. Panics when `lo` or `hi` is shorter than
/// `stride` or a group of the range is not whole inside `w`.
///
/// A faster version gives identical output.
pub fn lane_extremes(w: &[u16], stride: usize, a: usize, b: usize, lo: &mut [u16], hi: &mut [u16]) {
    let (lo, hi) = (&mut lo[..stride], &mut hi[..stride]);
    lo.fill(u16::MAX);
    hi.fill(u16::MIN);
    if a >= b {
        return;
    }
    for g in w[a * stride..b * stride].chunks_exact(stride) {
        for ((l, h), &x) in lo.iter_mut().zip(hi.iter_mut()).zip(g) {
            *l = (*l).min(x);
            *h = (*h).max(x);
        }
    }
}

/// The next record `x` blended into the running average `p` of the records before it, in place in `x`, at the weight
/// `a` (1/k while the average starts, 1/count after): `p + (x - p) * a` where `p` is finite, else `x`. The software
/// Average of the native records; the slices hold the same instants (the caller aligns them), and only the shorter
/// length of the two is blended.
///
/// A faster version gives each value within one rounding of the reference (a fused multiply-add rounds once).
pub fn average(x: &mut [f32], p: &[f32], a: f32) {
    for (x, &p) in x.iter_mut().zip(p) {
        if p.is_finite() {
            *x = p + (*x - p) * a;
        }
    }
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

    // Break it catches: a lane read from another word of the group, a group left out at either end of the range, the
    // empty range not named, or a lane beyond the stride written
    #[test]
    fn lane_extremes_reads_every_word_of_every_group_once() {
        let w: Vec<u16> = (0..40).map(|i| [7, 100, 0, 65535][i % 4] + [0, 3, 0, 0][i % 4] * (i as u16 / 4)).collect();
        let (mut lo, mut hi) = ([1u16; 5], [1u16; 5]);
        lane_extremes(&w, 4, 0, 10, &mut lo, &mut hi);
        assert_eq!((lo, hi), ([7, 100, 0, 65535, 1], [7, 127, 0, 65535, 1]));
        lane_extremes(&w, 4, 9, 10, &mut lo, &mut hi);
        assert_eq!((lo, hi), ([7, 127, 0, 65535, 1], [7, 127, 0, 65535, 1]));
        lane_extremes(&w, 4, 5, 5, &mut lo, &mut hi);
        assert_eq!((lo, hi), ([u16::MAX, u16::MAX, u16::MAX, u16::MAX, 1], [0, 0, 0, 0, 1]));
        // each lane as `word_extremes` reads it, at every stride
        for stride in [1, 2, 3, 4] {
            for (a, b) in [(0, 10), (1, 9), (3, 4), (0, 40 / stride)] {
                lane_extremes(&w, stride, a, b, &mut lo, &mut hi);
                for k in 0..stride {
                    assert_eq!((lo[k], hi[k]), word_extremes(&w, stride, k, a, b), "stride {stride} lane {k} {a}..{b}");
                }
            }
        }
    }

    #[test]
    fn average_blends_where_the_average_is_finite() {
        let mut x = [1.0, 2.0, 3.0, 4.0, 5.0];
        average(&mut x, &[0.0, f32::NAN, 1.0, f32::INFINITY], 0.25);
        assert_eq!(x, [0.25, 2.0, 1.5, 4.0, 5.0]);
        // a = 1: the record itself; the k-th of a plain mean
        let mut x = [3.0, -1.0];
        average(&mut x, &[1.0, 1.0], 1.0);
        assert_eq!(x, [3.0, -1.0]);
        let (mut p, mut k) = (vec![2.0f32], 1.0f32);
        for v in [4.0f32, 6.0, 8.0] {
            let mut x = vec![v];
            k += 1.0;
            average(&mut x, &p, 1.0 / k);
            p = x;
        }
        assert_eq!(p, [5.0]);
        average(&mut [], &[1.0], 0.5);
    }

    #[test]
    fn the_reference_table_holds_the_references() {
        assert_eq!((REFERENCE.min_max)(&[2.0, -1.0]), (-1.0, 2.0));
        assert_eq!((REFERENCE.word_extremes)(&[4, 9, 2], 1, 0, 0, 3), (2, 9));
        let (mut lo, mut hi) = ([0; 2], [0; 2]);
        (REFERENCE.lane_extremes)(&[4, 9, 2, 1], 2, 0, 2, &mut lo, &mut hi);
        assert_eq!((lo, hi), ([2, 1], [4, 9]));
    }
}
