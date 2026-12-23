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
//! record of a view, and a column on the screen is rounded once, as the hull of its pieces (`oos_dsp::lines::planned`).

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

    /// The picture of `draw_trace` as the points give it: the spans of `trace_points` (the columns and rows worked out
    /// with the expressions of `trace_columns`), each added pixel by pixel to the rows of the band. Returns the rows it
    /// added to.
    fn picture_of_points(band: &mut [u16], pw: usize, ph: usize, r_lo: usize, t: &Trace) -> std::ops::Range<usize> {
        let ch = &t.m.ch[t.c];
        let (wd, ht) = (pw as f32, ph as f32);
        let (tdiv, vdelay, ppd_x) = (t.view.0 as f64, t.view.1 as f64, wd as f64 / crate::model::HDIV as f64);
        let x_of =
            |k: usize| -> f32 { (((t.rec_t0 + k as f64 * t.dt - vdelay) / tdiv) * ppd_x + wd as f64 / 2.0) as f32 };
        let xs: Vec<f32> = (0..t.v.len()).map(x_of).collect();
        let k_y = (ht / crate::model::VDIV) / ch.volts_per_div();
        let y_of = |val: f32| ht / 2.0 - (val + ch.offset) * k_y;
        let (b0, b1) = (r_lo as i32, (r_lo + band.len() / pw) as i32);
        let (mut lo, mut hi) = (i32::MAX, i32::MIN);
        trace_points(&xs, t, (0, pw as i32), ph as i32, y_of, |_| t.w, &mut |cx, r0, r1, w| {
            let (a, b) = (r0.max(b0), r1.min(b1 - 1));
            for r in a..=b {
                let idx = ((r - b0) * pw as i32 + cx) as usize;
                band[idx] = band[idx].saturating_add(w);
                (lo, hi) = (lo.min(r), hi.max(r));
            }
        });
        if lo > hi {
            0..0
        } else {
            lo as usize..hi as usize + 1
        }
    }

    // Break it catches: a picture of `draw_trace` that differs in one pixel from the one the points give (a column's
    // span rounded otherwise by the board's kernel, a pixel added twice or to the wrong row of a band, a weight not
    // saturating, rows reported that it did not add to), over sparse screen records of every kind: flat and noisy,
    // edges, spikes, clipped beyond the picture, gaps, half rows, rows far off the screen; 1 to 3600 points, the
    // record before, inside or across the screen, every channel with its offset and scale, weights up to the
    // saturation of the counts, whole maps and bands of rows.
    #[test]
    fn draw_trace_puts_the_pixels_of_the_points() {
        let mut rng = Rng(0x51_7cc1_b727_220a);
        let mut cases = 0;
        for (pw, ph) in [(1024usize, 456usize), (970, 448), (1024, 328), (1024, 96), (64, 40), (1024, 1)] {
            for kind in 0..9 {
                for _ in 0..6 {
                    let mut m = Model { dots: crate::model::Dots::Off, ..Model::default() };
                    let c = (rng.next() * 4.0) as usize % 4;
                    m.ch[c].vscale = (rng.next() * crate::model::VSCALES.len() as f32) as usize;
                    m.ch[c].vscale = m.ch[c].vscale.min(crate::model::VSCALES.len() - 1);
                    m.ch[c].offset = (rng.next() - 0.5) * 8.0 * m.ch[c].volts_per_div();
                    let vpd = m.ch[c].volts_per_div();
                    let n = match kind % 3 {
                        0 => 3600,
                        1 => 1 + (rng.next() * 3600.0) as usize,
                        _ => 2 + (rng.next() * 40.0) as usize,
                    };
                    // the record's window against the screen's: the same, shifted, shorter or longer
                    let window = m.time_per_div() as f64 * 10.0;
                    let span = window * [1.0, 1.0, 0.37, 2.5, 1.0][(rng.next() * 5.0) as usize % 5];
                    let t0 = -span / 2.0 + window * (rng.next() as f64 - 0.5) * [0.0, 0.2, 1.3][kind % 3];
                    let mut y = 0.0f32;
                    let v: Vec<f32> = (0..n)
                        .map(|k| {
                            let r = rng.next();
                            y = match kind {
                                // flat with noise of a fraction of a row
                                0 => 0.003 * (r - 0.5) * vpd,
                                // a square with edges and noise
                                1 => (if (k / 300) % 2 == 0 { 1.6 } else { -1.6 }) * vpd + 0.01 * (r - 0.5) * vpd,
                                // spikes
                                2 if r < 0.02 => 3.5 * vpd,
                                2 => 0.0,
                                // clipped: far beyond the picture's top and bottom
                                3 => (r - 0.5) * 30.0 * vpd,
                                // gaps
                                4 if r < 0.03 => f32::NAN,
                                4 => y * 0.8 + (r - 0.5) * vpd,
                                // rows on halves
                                5 => ((r * 64.0).floor() - 32.0) * vpd / (ph as f32 / 8.0) * 0.5,
                                // rows far off the screen (beyond the hull's bound), now and then
                                6 if r < 0.01 => 1e6 * vpd,
                                // a sine over the screen
                                _ => 3.0 * vpd * (k as f32 * 0.011).sin() + 0.02 * (r - 0.5) * vpd,
                            };
                            y
                        })
                        .collect();
                    let w = [24u16, 1, 24 * 255, 40_000][(rng.next() * 4.0) as usize % 4];
                    let t = Trace {
                        c,
                        m: &m,
                        view: (m.time_per_div(), m.delay),
                        rec_t0: t0,
                        dt: span / n as f64,
                        v: &v,
                        w,
                        z: None,
                        pairs: false,
                    };
                    // a band of rows (or the whole map) over counts that are there already, some near saturation
                    let r_lo = if rng.next() < 0.5 { 0 } else { (rng.next() * ph as f32) as usize % ph };
                    let rows = if r_lo == 0 && rng.next() < 0.5 { ph } else { 1 + (rng.next() * 60.0) as usize };
                    let rows = rows.min(ph - r_lo);
                    let before: Vec<u16> = (0..pw * rows)
                        .map(|_| match (rng.next() * 8.0) as usize {
                            0 => 65_000,
                            1 => (rng.next() * 100.0) as u16,
                            _ => 0,
                        })
                        .collect();
                    let (mut want, mut got) = (before.clone(), before);
                    let want_rows = picture_of_points(&mut want, pw, ph, r_lo, &t);
                    let got_rows = super::super::draw_trace(&mut got, pw, ph, r_lo, &t);
                    let apart = want.iter().zip(&got).position(|(a, b)| a != b).map(|i| (i % pw, r_lo + i / pw));
                    assert!(
                        apart.is_none() && want_rows == got_rows,
                        "{pw}x{ph} kind {kind} n {n} channel {c} band {r_lo}+{rows}: first pixel apart at {apart:?}, \
                         rows {want_rows:?} vs {got_rows:?}"
                    );
                    cases += 1;
                }
            }
        }
        assert!(cases >= 300, "{cases}");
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
