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
    /// `correct_lane`
    pub correct_lane: CorrectLane,
    /// `average`
    pub average: fn(&mut [f32], &[f32], f32),
    /// `grid16_fixed`
    pub grid16_fixed: Grid16Fixed,
    /// `lines::reference`
    pub line_spans: crate::lines::LineSpans,
    /// `columns::add_spans`
    pub add_spans: AddSpans,
}

/// The kernel `word_extremes`: (words, stride, word, a, b) to (smallest, largest).
pub type WordExtremes = fn(&[u16], usize, usize, usize, usize) -> (u16, u16);

/// The kernel `lane_extremes`: (words, stride, a, b, lo, hi).
pub type LaneExtremes = fn(&[u16], usize, usize, usize, &mut [u16], &mut [u16]);

/// The kernel `correct_lane`: (words, stride, lane, offsets in sample order).
pub type CorrectLane = fn(&mut [u16], usize, usize, &[i32; 8]);

/// The kernel `grid16_fixed`: (samples, tap rows, first position, step, (mid, back), points).
pub type Grid16Fixed = fn(&[i16], &[[i16; TAPS]], i64, i64, (f32, f32), &mut [f32]);

/// The kernel `add_spans`: (map, its width, its first global column, (lo, hi) rows per global column, what was drawn,
/// weight).
pub type AddSpans = fn(&mut [u16], usize, usize, (&[i16], &[i16]), crate::columns::Drawn, u16);

/// Every kernel as its reference.
pub const REFERENCE: Kernels = Kernels {
    min_max,
    word_extremes,
    lane_extremes,
    correct_lane,
    average,
    grid16_fixed,
    line_spans: crate::lines::reference,
    add_spans: crate::columns::add_spans,
};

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

/// Subtract the repeating eight offsets from one lane of interleaved unsigned codes, clamping to the code range.
/// Group k uses offsets[k % 8], including a final cut group if it contains the lane. Other lanes are untouched.
/// Panics unless lane < stride. A family version gives identical output.
pub fn correct_lane(w: &mut [u16], stride: usize, lane: usize, offsets: &[i32; 8]) {
    assert!(lane < stride);
    for (k, x) in w.iter_mut().skip(lane).step_by(stride).enumerate() {
        *x = (*x as i32).saturating_sub(offsets[k % 8]).clamp(0, 65535) as u16;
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

/// Taps of the fixed-point dot products (`dot16_fixed`): the 2 * 8 neighbours of a `interp::lanczos8_fixed` point.
pub const TAPS: usize = 16;

/// The dot product of 16 samples and 16 taps of `grid16_fixed`: 16-bit products summed in 32 bits, the halves side by
/// side (the compiler makes widening multiply-adds of it). The sum wraps at 32 bits, so every order of adding gives
/// the same bits; the grid's inputs never come near it (samples within +-32767, the taps of a phase add up to less
/// than 2^16 in absolute value).
#[inline]
pub fn dot16_fixed(s: &[i16; TAPS], w: &[i16; TAPS]) -> i32 {
    const H: usize = TAPS / 2;
    let mut acc = [0i32; H];
    for j in 0..H {
        acc[j] = (s[j] as i32 * w[j] as i32).wrapping_add(s[j + H] as i32 * w[j + H] as i32);
    }
    acc.iter().fold(0i32, |a, &x| a.wrapping_add(x))
}

/// Fraction bits of the positions of `grid16_fixed` (in samples).
pub const POS_BITS: u32 = 36;

/// Tap rows of `grid16_fixed` after the first: a row for each 1/`PHASES` of a sample, from 0 to 1.
pub const PHASES: usize = 1024;

/// The place of the point at position `p` (in units of 2^-`POS_BITS` samples) of `grid16_fixed`: the first of its
/// `TAPS` samples, floor(p) - 7, and its tap row, the fraction of p rounded to 1/`PHASES` (halves up).
#[inline(always)]
pub fn grid_place(p: i64) -> (usize, usize) {
    const SHIFT: u32 = POS_BITS - PHASES.trailing_zeros();
    let row = (((p & ((1i64 << POS_BITS) - 1)) + (1i64 << (SHIFT - 1))) >> SHIFT) as usize;
    (((p >> POS_BITS) - (TAPS as i64 / 2 - 1)) as usize, row.min(PHASES))
}

/// The points of the fixed-point grid of `interp::lanczos8_fixed`: the point k at the position p + k * dp (in units
/// of 2^-`POS_BITS` samples, `grid_place`) is `mid + dot16_fixed(window, row) as f32 * back`, its dot product of the
/// `TAPS` samples of `s` from its first and the tap row `taps[row]`, then an f32 multiply and an f32 add (two
/// roundings, not a fused multiply-add). The positions stay within i64. Panics when a point's samples or row lie
/// outside `s` or `taps`.
///
/// A faster version gives identical output for every input (it may compute the points in any order, and read a
/// window once for the points that share it).
pub fn grid16_fixed(s: &[i16], taps: &[[i16; TAPS]], p: i64, dp: i64, (mid, back): (f32, f32), out: &mut [f32]) {
    let mut p = p;
    for y in out {
        let (first, row) = grid_place(p);
        let w = s[first..].first_chunk().expect("a point's samples lie inside the record");
        *y = mid + dot16_fixed(w, &taps[row]) as f32 * back;
        p += dp;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correction_clamps_only_the_selected_lane() {
        let offsets = [i32::MIN, i32::MAX, -1, 1, 0, 7, -7, 2];
        for stride in 1..=4 {
            for lane in 0..stride {
                for n in 0..=17 * stride {
                    let mut w: Vec<u16> = (0..n).map(|i| [0, 65535, 100][i % 3]).collect();
                    let expected: Vec<u16> = w
                        .iter()
                        .enumerate()
                        .map(|(i, &x)| {
                            if i % stride == lane {
                                (x as i64 - offsets[(i / stride) % 8] as i64).clamp(0, 65535) as u16
                            } else {
                                x
                            }
                        })
                        .collect();
                    correct_lane(&mut w, stride, lane, &offsets);
                    assert_eq!(w, expected);
                }
            }
        }
    }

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

    // Break it catches: a tap left out or paired with the wrong sample, a sum that panics or saturates instead of
    // wrapping at 32 bits.
    #[test]
    fn dot16_fixed_sums_every_product_and_wraps() {
        let s: [i16; TAPS] = std::array::from_fn(|j| j as i16 - 7);
        let w: [i16; TAPS] = std::array::from_fn(|j| 100 * j as i16 + 3);
        let want: i32 = (0..TAPS).map(|j| (j as i32 - 7) * (100 * j as i32 + 3)).sum();
        assert_eq!(dot16_fixed(&s, &w), want);
        assert_eq!(dot16_fixed(&[0; TAPS], &w), 0);
        let one: [i16; TAPS] = std::array::from_fn(|j| (j == 11) as i16);
        assert_eq!(dot16_fixed(&one, &w), 1103);
        // 16 products of 2^30 are 2^34, which wraps to 0; 16 of -(2^30 - 2^15) wrap as i32 does
        assert_eq!(dot16_fixed(&[i16::MIN; TAPS], &[i16::MIN; TAPS]), 0);
        let p = i16::MIN as i32 * i16::MAX as i32;
        assert_eq!(dot16_fixed(&[i16::MIN; TAPS], &[i16::MAX; TAPS]), (0..TAPS).fold(0i32, |a, _| a.wrapping_add(p)));
    }

    #[test]
    fn the_reference_table_holds_the_references() {
        assert_eq!((REFERENCE.min_max)(&[2.0, -1.0]), (-1.0, 2.0));
        assert_eq!((REFERENCE.word_extremes)(&[4, 9, 2], 1, 0, 0, 3), (2, 9));
        let (mut lo, mut hi) = ([0; 2], [0; 2]);
        (REFERENCE.lane_extremes)(&[4, 9, 2, 1], 2, 0, 2, &mut lo, &mut hi);
        assert_eq!((lo, hi), ([2, 1], [4, 9]));
        let mut out = [0.0; 2];
        (REFERENCE.grid16_fixed)(&[3; 20], &[[-2; TAPS]], 7 << POS_BITS, 1, (1.0, 0.5), &mut out);
        assert_eq!(out, [-47.0, -47.0]);
    }

    // Break it catches: a window that starts at another sample than floor(p) - 7, a row rounded down or not clamped to
    // the last, a fraction taken from the wrong bits.
    #[test]
    fn grid_place_takes_the_window_and_the_rounded_phase() {
        let one = 1i64 << POS_BITS;
        let half_row = one / PHASES as i64 / 2;
        assert_eq!(grid_place(7 * one), (0, 0));
        assert_eq!(grid_place(7 * one + half_row - 1), (0, 0));
        assert_eq!(grid_place(7 * one + half_row), (0, 1));
        assert_eq!(grid_place(10 * one + one / 2), (3, PHASES / 2));
        // just below the next sample: the last row, in the window of this sample
        assert_eq!(grid_place(8 * one - 1), (0, PHASES));
        assert_eq!(grid_place(8 * one), (1, 0));
    }

    // Break it catches: a point that reads another window or row than its position's, a step added twice or not at
    // all, the scale applied in another order.
    #[test]
    fn grid16_fixed_is_the_dot_product_of_each_points_window_and_row() {
        let s: Vec<i16> = (0..40).map(|k| (k * k) as i16 - 300).collect();
        let taps: Vec<[i16; TAPS]> =
            (0..=PHASES).map(|r| std::array::from_fn(|j| (r as i16 % 97) - j as i16 * 3)).collect();
        let one = 1i64 << POS_BITS;
        let (p, dp, mid, back) = (9 * one + one / 3, one / 7 + 12345, 0.3f32, 1.0f32 / 3.0);
        let mut out = vec![0.0; 60];
        grid16_fixed(&s, &taps, p, dp, (mid, back), &mut out);
        for (k, &y) in out.iter().enumerate() {
            let (first, row) = grid_place(p + k as i64 * dp);
            let d: i64 = (0..TAPS).map(|j| s[first + j] as i64 * taps[row][j] as i64).sum();
            assert_eq!(y.to_bits(), (mid + (d as f32) * back).to_bits(), "point {k}");
        }
    }
}
