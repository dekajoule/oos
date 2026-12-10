// SPDX-License-Identifier: GPL-2.0-or-later

//! The lines of a trace without the Z input (`trace_columns`), column by column with one rounding a column instead of
//! two a segment: the same spans, in the same order, as `trace_points` puts them.
//!
//! `trace_points` rounds every segment's rows and joins the spans of one column (`pending`). On a sparse screen record
//! (3600 points, a column holds about four) that was more than twice the cost of the interpolation itself on the host
//! (1 channel, 5 ns/div: 18 us of 33 us a frame). The kernel `line_spans` (`oos_dsp::lines`, ADR 0083) gives each
//! column its span at once: a segment inside one column only widens the column's extremes in pixels, and the column is
//! rounded once: the segments of a column form a chain (each starts at the point the one before ended), so their rounded
//! spans overlap or touch, and the hull of those inside the picture is the rounded hull of their extremes, clipped to
//! the picture (rounding and clipping keep the order). Pieces of a segment that crosses columns are rounded as
//! `trace_points` rounds them and join the hull of their column. The caller takes this path only where no row is NaN
//! (`Rows::plain`) and the columns of the points never decrease. The board's version works from a plan of the view
//! (`oos_dsp::lines::Plan`, kept with the columns of the points): the fractions of the crossings are the same for every
//! record of a view.

use crate::board::Board;
use oos_dsp::lines::{Plan, Rows, Span};
use std::cell::RefCell;

thread_local! {
    /// the spans of the record being drawn
    static SPANS: RefCell<Vec<Span>> = const { RefCell::new(Vec::new()) };
}

/// The line segments between the points `v` (the columns and runs of the view in `plan`, rows `rows`), each column's
/// span put once with weight `w`, for the columns `c_lo..c_hi` (`c_lo` >= 0) of a picture `hi` rows high; a sample that
/// is not finite ends the line. The spans and their order of `trace_points` without the Z input.
pub(super) fn trace_lines(
    plan: &Plan,
    v: &[f32],
    rows: Rows,
    (c_lo, c_hi): (i32, i32),
    hi: i32,
    w: u16,
    put: &mut impl FnMut(i32, i32, i32, u16),
) {
    let kernel = crate::board::board().kernels().line_spans;
    SPANS.with(|s| {
        let mut s = s.borrow_mut();
        s.clear();
        kernel(plan, v, rows, (c_lo, c_hi), hi, &mut s);
        for &(c, a, b) in s.iter() {
            put(c, a, b, w);
        }
    });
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

    /// The spans `trace_points` puts for the points `v` at the columns `xs`, those of the reference kernel and those
    /// of `trace_lines` (the board's kernel of the plan).
    fn all(xs: &[f32], v: &[f32], cols: (i32, i32), hi: i32, y: (f32, f32, f32)) -> [Vec<(i32, i32, i32, u16)>; 3] {
        let m = Model::default();
        let t = Trace { c: 0, m: &m, view: (1.0, 0.0), rec_t0: 0.0, dt: 1.0, v, w: 24, z: None, pairs: false };
        let (cy, off, k_y) = y;
        let y_of = |val: f32| cy - (val + off) * k_y;
        let mut a = Vec::new();
        trace_points(xs, &t, cols, hi, y_of, |_| 24, &mut |c, r0, r1, w| a.push((c, r0, r1, w)));
        let floors: Vec<i32> = xs.iter().map(|x| x.floor() as i32).collect();
        let plan = Plan::new(xs, &floors);
        let rows = Rows { cy, offset: off, k_y };
        let mut r = Vec::new();
        oos_dsp::lines::reference(&plan, v, rows, cols, hi, &mut r);
        let mut b = Vec::new();
        trace_lines(&plan, v, rows, cols, hi, 24, &mut |c, r0, r1, w| b.push((c, r0, r1, w)));
        [a, r.into_iter().map(|(c, a, b)| (c, a, b, 24)).collect(), b]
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
                        let [a, r, b] = all(&xs, &v, cols, hi, (hi as f32 / 2.0, 0.13, gain));
                        for (name, got) in [("reference", &r), ("trace_lines", &b)] {
                            assert!(
                                a == *got,
                                "{name}, step {step} start {x_start} cols {cols:?} kind {kind}: {} spans vs {}, first apart at {:?}",
                                a.len(),
                                got.len(),
                                a.iter().zip(got).position(|(p, q)| p != q)
                            );
                        }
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
        let plain = |cy, offset, k_y| Rows { cy, offset, k_y }.plain();
        assert!(plain(228.0, -1.65, 56.0));
        for (cy, off, k_y) in
            [(228.0, f32::NAN, 56.0), (228.0, 0.0, 0.0), (228.0, 0.0, f32::INFINITY), (f32::NAN, 0.0, 1.0)]
        {
            assert!(!plain(cy, off, k_y), "{cy} {off} {k_y}");
        }
    }

    /// Host timing (tools/perf-guard.sh): the spans of a sparse screen record (3600 points, 1024 columns, a noisy
    /// trace with edges) through the board's kernel of the plan against the reference kernel, and `trace_points` as
    /// they were drawn before the lines. Both must be cheaper.
    #[test]
    #[ignore]
    fn perf_guard_trace_lines() {
        let mut rng = Rng(7);
        let n = 3600;
        let v: Vec<f32> =
            (0..n).map(|k| if (k / 300) % 2 == 0 { 1.0 } else { -1.0 } + (rng.next() - 0.5) * 0.1).collect();
        let xs: Vec<f32> = (0..n).map(|k| k as f32 * 1024.0 / n as f32).collect();
        let floors: Vec<i32> = xs.iter().map(|x| x.floor() as i32).collect();
        let plan = Plan::new(&xs, &floors);
        let m = Model::default();
        let t = Trace { c: 0, m: &m, view: (1.0, 0.0), rec_t0: 0.0, dt: 1.0, v: &v, w: 24, z: None, pairs: false };
        let y_of = |val: f32| 228.0 - (val + 0.0) * 56.0;
        let rows = Rows { cy: 228.0, offset: 0.0, k_y: 56.0 };
        let (mut s0, mut s1, mut s2) = (0i64, 0i64, 0i64);
        let mut buf = Vec::new();
        let (points, lines) = crate::perfguard::best_pair(
            crate::perfguard::ROUNDS,
            300,
            || trace_points(&xs, &t, (0, 1024), 456, y_of, |_| 24, &mut |_, a, b, _| s0 += (b - a) as i64),
            || {
                buf.clear();
                oos_dsp::lines::reference(&plan, &v, rows, (0, 1024), 456, &mut buf);
                s1 += buf.len() as i64;
            },
        );
        let (reference, planned) = crate::perfguard::best_pair(
            crate::perfguard::ROUNDS,
            300,
            || {
                buf.clear();
                oos_dsp::lines::reference(&plan, &v, rows, (0, 1024), 456, &mut buf);
                s1 += buf.len() as i64;
            },
            || trace_lines(&plan, &v, rows, (0, 1024), 456, 24, &mut |_, a, b, _| s2 += (b - a) as i64),
        );
        std::hint::black_box((s0, s1, s2));
        let (r, q) = (lines.as_secs_f64() / points.as_secs_f64(), planned.as_secs_f64() / reference.as_secs_f64());
        println!("spans of 3600 points: trace_points {points:?}, reference {lines:?} (ratio {r:.2}); reference {reference:?}, planned (with puts) {planned:?} (ratio {q:.2})");
        assert!(r <= 0.8, "the reference must be cheaper than trace_points: ratio {r:.2}");
        assert!(q <= 0.8, "the planned kernel must be cheaper than the reference: ratio {q:.2}");
    }
}
