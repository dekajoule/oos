// SPDX-License-Identifier: GPL-2.0-or-later

//! The lines of a trace without the Z input (`trace_columns`), column by column with one rounding a column instead of
//! two a segment: the same spans, in the same order, as `trace_points` puts them.
//!
//! `trace_points` rounds every segment's rows and joins the spans of one column (`pending`). On a sparse screen record
//! (3600 points, a column holds about four) that was more than twice the cost of the interpolation itself on the host
//! (1 channel, 5 ns/div: 18 us of 33 us a frame). Here a segment inside one column only widens the column's extremes
//! in pixels, and the column is rounded once: the segments of a column form a chain (each starts at the point the one
//! before ended), so their rounded spans overlap or touch, and the hull of those inside the picture is the rounded
//! hull of their extremes, clipped to the picture (rounding and clipping keep the order). Pieces of a segment that
//! crosses columns are rounded as `trace_points` rounds them and join the hull of their column. The caller takes this
//! path only where no row is NaN (`plain_rows`) and the columns of the points never decrease.

/// The column being collected: its number `c` (`i32::MIN` before the first), the extremes of the points of its
/// segments (`lo` > `hi` without one), and the rows `a`..=`b` of the crossing pieces put there (`a` > `b` without one).
/// Kept in locals of the loop: in a struct behind a reference each point waited for the store of the one before.
#[derive(Clone, Copy)]
struct Column {
    c: i32,
    lo: f32,
    hi: f32,
    a: i32,
    b: i32,
}

impl Column {
    const NONE: Column = Column { c: i32::MIN, lo: f32::INFINITY, hi: f32::NEG_INFINITY, a: i32::MAX, b: i32::MIN };

    /// Its span, if it has rows in a picture `hi` rows high.
    #[inline]
    fn span(self, hi: i32) -> Option<(i32, i32)> {
        let (mut a, mut b) = (self.a, self.b);
        if self.lo <= self.hi {
            let (r0, r1) = ((self.lo.round() as i32).max(0), (self.hi.round() as i32).min(hi - 1));
            if r0 <= r1 {
                (a, b) = (a.min(r0), b.max(r1));
            }
        }
        (a <= b).then_some((a, b))
    }
}

/// Whether the rows `cy - (v + offset) * k_y` of finite samples `v` are never NaN, so that `trace_lines` applies: a
/// finite sum times a finite non-zero factor is finite or infinite, never NaN, and so is a finite centre minus it.
pub(super) fn plain_rows(cy: f32, offset: f32, k_y: f32) -> bool {
    cy.is_finite() && offset.is_finite() && k_y.is_finite() && k_y != 0.0
}

/// The line segments between the points `v` (columns `xs`, their floors `cols`, never decreasing, rows `y_of`), each
/// column's span put once with weight `w`, for the columns `c_lo..c_hi` (`c_lo` >= 0) of a picture `hi` rows high; a
/// sample that is not finite ends the line. The spans and their order of `trace_points` without the Z input.
pub(super) fn trace_lines(
    (xs, cols): (&[f32], &[i32]),
    v: &[f32],
    (c_lo, c_hi): (i32, i32),
    hi: i32,
    y_of: impl Fn(f32) -> f32,
    w: u16,
    put: &mut impl FnMut(i32, i32, i32, u16),
) {
    debug_assert!(c_lo >= 0, "i32::MIN marks no column");
    let mut col = Column::NONE;
    // the column `c` from here on: the one before is put first
    let mut start = |col: &mut Column, c: i32| {
        if col.c != c {
            if let Some((a, b)) = col.span(hi) {
                put(col.c, a, b, w);
            }
            *col = Column { c, ..Column::NONE };
        }
    };
    // the point before: column, row, floor of the column; none after a gap
    let (mut x0, mut y0, mut cx0, mut joined) = (0.0f32, 0.0f32, 0i32, false);
    for ((&val, &x1), &cx1) in v.iter().zip(xs).zip(cols) {
        if !val.is_finite() {
            joined = false;
            start(&mut col, i32::MIN);
            continue;
        }
        let y1 = y_of(val);
        if joined && cx1 >= c_lo && cx0 < c_hi {
            if cx0 == cx1 {
                start(&mut col, cx1);
                (col.lo, col.hi) = (col.lo.min(y0.min(y1)), col.hi.max(y0.max(y1)));
            } else {
                // the pieces of `trace_points`, expression for expression
                let inv = 1.0 / (x1 - x0);
                for cx in cx0.max(c_lo)..=cx1.min(c_hi - 1) {
                    let ta = ((cx as f32 - x0) * inv).clamp(0.0, 1.0);
                    let tb = ((cx as f32 + 1.0 - x0) * inv).clamp(0.0, 1.0);
                    let (ya, yb) = (y0 + (y1 - y0) * ta, y0 + (y1 - y0) * tb);
                    let (lo, hi_) = if ya < yb { (ya, yb) } else { (yb, ya) };
                    let r0 = (lo.round() as i32).max(0);
                    let r1 = (hi_.round() as i32).min(hi - 1);
                    if r0 <= r1 {
                        start(&mut col, cx);
                        (col.a, col.b) = (col.a.min(r0), col.b.max(r1));
                    }
                }
            }
        }
        (x0, y0, cx0, joined) = (x1, y1, cx1, true);
    }
    start(&mut col, i32::MIN);
}

#[cfg(test)]
mod tests {
    use super::super::{trace_points, Trace};
    use super::*;
    use crate::model::Model;

    /// A small generator for the cases (xorshift).
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }
    }

    /// The spans `trace_points` puts for the points `v` at the columns `xs`, and those of `trace_lines`.
    fn both(xs: &[f32], v: &[f32], cols: (i32, i32), hi: i32, y: (f32, f32, f32)) -> [Vec<(i32, i32, i32, u16)>; 2] {
        let m = Model::default();
        let t = Trace { c: 0, m: &m, view: (1.0, 0.0), rec_t0: 0.0, dt: 1.0, v, w: 24, z: None, pairs: false };
        let (cy, off, k_y) = y;
        let y_of = |val: f32| cy - (val + off) * k_y;
        let (mut a, mut b) = (Vec::new(), Vec::new());
        trace_points(xs, &t, cols, hi, y_of, |_| 24, &mut |c, r0, r1, w| a.push((c, r0, r1, w)));
        let floors: Vec<i32> = xs.iter().map(|x| x.floor() as i32).collect();
        trace_lines((xs, &floors), v, cols, hi, y_of, 24, &mut |c, r0, r1, w| b.push((c, r0, r1, w)));
        [a, b]
    }

    // Break it catches: a column rounded differently from the segments' own spans (a half-row tie, a segment outside
    // the picture joined into the hull, an infinite row), a span put twice or in another order, a crossing piece
    // dropped or put in the wrong column, a gap (NaN) that does not end the line, or the band's columns not kept.
    #[test]
    fn lines_put_the_spans_of_trace_points() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut cases = 0;
        for step in [0.004f32, 0.07, 0.2844, 0.5, 1.0, 1.7, 3.7, 40.0] {
            for x_start in [-30.5f32, -0.25, 0.0, 3.3] {
                for (cols, hi) in [((0, 1024), 456), ((100, 300), 456), ((0, 1), 456), ((7, 9), 40)] {
                    for kind in 0..6 {
                        let n = 600 + (rng.next() * 3000.0) as usize;
                        let mut y = 0.0f32;
                        let v: Vec<f32> = (0..n)
                            .map(|_| {
                                let r = rng.next();
                                y = match kind {
                                    // a slow walk across the picture and beyond its edges
                                    0 => y + (r - 0.5) * 0.3,
                                    // jumps between two levels (edges) with noise
                                    1 => (if r < 0.05 { -y.signum() } else { y.signum().max(0.0) * 2.0 - 1.0 }) * 3.0,
                                    // rows on the half: a sample at a multiple of 1/4 V gives half rows below
                                    2 => ((r * 16.0).floor() - 8.0) * 0.25,
                                    // gaps
                                    3 if r < 0.02 => f32::NAN,
                                    3 => (r - 0.5) * 6.0,
                                    // far outside the picture, infinite rows
                                    4 if r < 0.03 => f32::MAX * if r < 0.015 { 1.0 } else { -1.0 },
                                    4 => (r - 0.5) * 40.0,
                                    _ => y * 0.9 + (r - 0.5) * 2.0,
                                };
                                y
                            })
                            .collect();
                        // the columns, never decreasing, some points on the same place
                        let xs: Vec<f32> = (0..n).map(|k| x_start + (k / 2 * 2) as f32 * step * 0.5).collect();
                        let gain = [56.0f32, 1.0 / 3.0, 113.7][kind % 3];
                        let [a, b] = both(&xs, &v, cols, hi, (hi as f32 / 2.0, 0.13, gain));
                        assert!(
                            a == b,
                            "step {step} start {x_start} cols {cols:?} kind {kind}: {} spans vs {}, first apart at {:?}",
                            a.len(),
                            b.len(),
                            a.iter().zip(&b).position(|(p, q)| p != q)
                        );
                        cases += 1;
                    }
                }
            }
        }
        assert!(cases > 700, "{cases}");
    }

    // Break it catches: `trace_columns` drawing through `trace_lines` where its rows can be NaN.
    #[test]
    fn rows_that_can_be_nan_keep_trace_points() {
        assert!(plain_rows(228.0, -1.65, 56.0));
        for (cy, off, k_y) in
            [(228.0, f32::NAN, 56.0), (228.0, 0.0, 0.0), (228.0, 0.0, f32::INFINITY), (f32::NAN, 0.0, 1.0)]
        {
            assert!(!plain_rows(cy, off, k_y), "{cy} {off} {k_y}");
        }
    }

    /// Host timing (tools/perf-guard.sh): the spans of a sparse screen record (3600 points, 1024 columns, a noisy
    /// trace with edges) through `trace_lines` against `trace_points`. Never slower.
    #[test]
    #[ignore]
    fn perf_guard_trace_lines() {
        let mut rng = Rng(7);
        let n = 3600;
        let v: Vec<f32> =
            (0..n).map(|k| if (k / 300) % 2 == 0 { 1.0 } else { -1.0 } + (rng.next() - 0.5) * 0.1).collect();
        let xs: Vec<f32> = (0..n).map(|k| k as f32 * 1024.0 / n as f32).collect();
        let floors: Vec<i32> = xs.iter().map(|x| x.floor() as i32).collect();
        let m = Model::default();
        let t = Trace { c: 0, m: &m, view: (1.0, 0.0), rec_t0: 0.0, dt: 1.0, v: &v, w: 24, z: None, pairs: false };
        let y_of = |val: f32| 228.0 - (val + 0.0) * 56.0;
        let (mut s0, mut s1) = (0i64, 0i64);
        let (old, new) = crate::perfguard::best_pair(
            crate::perfguard::ROUNDS,
            300,
            || trace_points(&xs, &t, (0, 1024), 456, y_of, |_| 24, &mut |_, a, b, _| s0 += (b - a) as i64),
            || trace_lines((&xs, &floors), &v, (0, 1024), 456, y_of, 24, &mut |_, a, b, _| s1 += (b - a) as i64),
        );
        std::hint::black_box((s0, s1));
        let r = new.as_secs_f64() / old.as_secs_f64();
        println!("spans of 3600 points: trace_points {old:?}, trace_lines {new:?} (ratio {r:.2})");
        assert!(r <= 0.8, "trace_lines must be cheaper: ratio {r:.2}");
    }
}
