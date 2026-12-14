// SPDX-License-Identifier: GPL-2.0-or-later

//! The trigger refinement of a record around its hardware trigger point, on volts. `edge_smooth` smooths and scans up
//! to half a screen on each side of the hardware trigger point, although the hardware usually put the edge within a
//! sample or two of it. `edge_smooth_near` (fork, docs/fork/perf-plan.md item 3) first searches `NEAR_COLS` screen
//! columns around the point and keeps that answer only when it provably equals the wide one; otherwise it runs the
//! wide search. `codes::refine_lane` runs the same search on a lane of codes, decoding only what it searches.
//!
//! Why the near answer is the wide one when it is accepted: `edges::trigger_edges` keeps one armed flag per
//! direction. A sample below level - h arms the rising comparator and disarms the falling one (it is below the level);
//! a sample above level + h does the reverse. So both flags after such an out-of-band sample are the same whatever came
//! before, and after the first out-of-band sample in the near window both windows see the same states and the same
//! edges, each decided at its own crossing. Let d be the distance of the near result from `pre`. When the near window
//! has an out-of-band sample before `pre` - d, every wide edge within d is also a near edge, in the same order: the
//! nearest one (and the nearest of either direction) is the same. The near search also asks for an out-of-band sample
//! after `pre` + d, so that the firing samples of those edges lie inside the near window. The times can differ in the
//! last bits (the running sum starts at another sample, the window offset is added in another order), far below 1e-6
//! sample.
//!
//! A search whose span lies within the near window, or one kept to a near window by `EdgeSeek::near`
//! (`wave::trig_near_only` of oos-ui), is answered from the window alone, in the arithmetic of the wide search.

use crate::edges::{trigger_edges, Edge};

/// The edge `edge_smooth` (and `edge_near_window`) looks for: the trigger `level` with hysteresis `hyst`, the direction
/// (`rising`, or `either`), +-`span` samples around the point, smoothed over `l` samples.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeSeek {
    pub level: f32,
    pub hyst: f32,
    pub rising: bool,
    pub either: bool,
    pub span: usize,
    pub l: usize,
    /// the span is a near window (`EdgeSeek::near`): the search is answered from +-(`span` + `l`) samples around the
    /// point alone (`near_window`), never from all of them, whatever `near_span(l)` is
    pub bounded: bool,
}

impl EdgeSeek {
    /// The fields in the order `edge_smooth` took them as arguments.
    pub const fn new(level: f32, hyst: f32, rising: bool, either: bool, span: usize, l: usize) -> Self {
        EdgeSeek { level, hyst, rising, either, span, l, bounded: false }
    }

    /// The same search kept to the near window of a screen column of `col` samples: the span is at most
    /// `near_span(col)`, the smoothing `l` stays. The edge found then lies at most the span plus half a smoothing from
    /// the point (the smoothed samples reach that far, `smoothed`). `col` is the caller's screen column, not its
    /// smoothing, so that consumers smoothing differently search one window (oos-ui's `wave::trig_near_only` says where:
    /// AC and LF-reject coupling, the raw window of a deep record, an edge trigger read at the full rate; the column is
    /// `near_col`). The search is answered from the samples of that span alone (`near_window`,
    /// `edge_near_window`), also where `col` is wider than `l` (a map wider than the screen's columns smooths to fewer
    /// samples than `near_span(col)` counts).
    pub fn near(self, col: usize) -> Self {
        EdgeSeek { span: self.span.min(near_span(col)), bounded: true, ..self }
    }

    /// Half width of the near search in samples: the span of a bounded search, else `near_span(l)`.
    pub fn reach(&self) -> usize {
        if self.bounded {
            self.span
        } else {
            near_span(self.l)
        }
    }
}

/// Where the edge of the set direction is, seen at the resolution of the screen: `v` around `pre` (+-`span` samples)
/// smoothed by a centred moving average of `l` samples (one screen column), then the hardware's comparators with
/// hysteresis `hyst` (`trigger_edges`: a rising edge arms below level - `hyst` and fires at the level), the edge of the
/// set direction nearest to `pre`. Noise larger than the band (a slow sine at a high rate) cannot make an edge of the
/// other direction look right, which a test on single samples cannot rule out. Only edges at times `fits` accepts
/// count. Returns the edge and the nearest edge of either direction (for the statistics).
pub fn edge_smooth(v: &[f32], pre: usize, seek: EdgeSeek, fits: impl Fn(f64) -> bool) -> (Option<f64>, Option<Edge>) {
    edge_smooth_in(v, 0, v.len(), pre, seek, fits)
}

/// `edge_smooth` on `v` = samples `base..` of a frame of `len` samples, `pre` +-(`span` + `l`) among them: the same
/// answer in the same arithmetic (`smoothed` works on the frame's indices).
pub(crate) fn edge_smooth_in(
    v: &[f32],
    base: usize,
    len: usize,
    pre: usize,
    seek: EdgeSeek,
    fits: impl Fn(f64) -> bool,
) -> (Option<f64>, Option<Edge>) {
    let EdgeSeek { level, hyst, rising, either, span, l, .. } = seek;
    let l = l.max(1);
    let Some((a, s)) = smoothed(v, base, len, pre, span, l, level) else {
        return (None, None);
    };
    let edges = trigger_edges(&s, level, hyst);
    let d = |e: &Edge| (a as f64 + e.t - pre as f64).abs();
    let near = |ok: &dyn Fn(&Edge) -> bool| {
        edges.iter().filter(|e| ok(e) && fits(a as f64 + e.t)).min_by(|p, q| d(p).total_cmp(&d(q))).copied()
    };
    let want = near(&|e| either || e.rising == rising).map(|e| a as f64 + e.t);
    (want, near(&|_| true).map(|e| Edge { t: a as f64 + e.t, ..e }))
}

/// Centred means of `l` >= 1 samples at `pre` +-`span`; `v` = samples `base..` of `len`. First index, means (or NaN).
fn smoothed(
    v: &[f32],
    base: usize,
    len: usize,
    pre: usize,
    span: usize,
    l: usize,
    level: f32,
) -> Option<(usize, Vec<f32>)> {
    let a = pre.saturating_sub(span + l);
    let b = (pre + span + l).min(len);
    if b <= a + 2 * l {
        return None;
    }
    // running sum over the window; NaN samples count as the level (none in hardware frames)
    let x = |i: usize| {
        let y = v[i - base];
        if y.is_finite() {
            y as f64
        } else {
            level as f64
        }
    };
    let mut s = Vec::with_capacity(b - a);
    let mut sum = 0.0;
    let half = l / 2;
    for i in a..(a + l).min(b) {
        sum += x(i);
    }
    // s[j] = mean of v[a + j - half .. a + j - half + l], defined from j = half
    for j in 0..(b - a) {
        let lo = a + j;
        if j >= half && lo + l - half <= b {
            s.push((sum / l as f64) as f32);
            if lo + l - half < b {
                sum += x(lo + l - half) - x(lo - half);
            }
        } else {
            s.push(f32::NAN);
        }
    }
    Some((a, s))
}

/// Half width of the near search in screen columns (plus `NEAR_PAD` samples).
pub const NEAR_COLS: usize = 16;
pub const NEAR_PAD: usize = 64;

/// `edge_smooth` with the same arguments and the same result, searched near `pre` first.
pub fn edge_smooth_near(
    v: &[f32],
    pre: usize,
    seek: EdgeSeek,
    fits: impl Fn(f64) -> bool,
) -> (Option<f64>, Option<Edge>) {
    if let Some(r) = edge_near_window(v, 0, v.len(), pre, seek, &fits) {
        return r;
    }
    edge_smooth(v, pre, seek, fits)
}

/// Half width of the near search in samples with a smoothing of `l` samples (a screen column).
pub fn near_span(l: usize) -> usize {
    NEAR_COLS * l.max(1) + NEAR_PAD
}

/// Samples of the screen column that the near window of the trigger is counted in (`EdgeSeek::near`), for a screen of
/// `screen` samples: the screen over `NEAR_COLUMNS`, 1 to 256.
pub fn near_col(screen: f64) -> usize {
    (screen / NEAR_COLUMNS).floor().clamp(1.0, 256.0) as usize
}

/// The columns of the screen that `near_col` counts: the width of the panel's main picture with nothing beside it,
/// fixed so that the window does not follow the layout.
pub const NEAR_COLUMNS: f64 = 1024.0;

/// Samples `edge_near_window` needs of a frame of `len` samples for `seek`: `near_window(pre, len, seek)` = start..end.
pub fn near_window(pre: usize, len: usize, seek: EdgeSeek) -> (usize, usize) {
    let l = seek.l.max(1);
    let near = seek.reach();
    (pre.saturating_sub(near + l), (pre + near + l).min(len))
}

/// The near search of `edge_smooth_near` alone, on a window of the samples: `v` holds samples `base..` of a frame of
/// `len` samples and covers `near_window`. Some where `edge_smooth_near` answers from the near search (the same
/// answer, the same arithmetic), None where it runs the wide search (then call it on all samples). A `span` within the
/// near window (`EdgeSeek::reach`, a bounded search always) is always answered: by `edge_smooth_in` on the window.
pub fn edge_near_window(
    v: &[f32],
    base: usize,
    len: usize,
    pre: usize,
    seek: EdgeSeek,
    fits: impl Fn(f64) -> bool,
) -> Option<(Option<f64>, Option<Edge>)> {
    let EdgeSeek { level, hyst, rising, either, span, l, .. } = seek;
    let l = l.max(1);
    let near = seek.reach();
    if near >= span {
        return Some(edge_smooth_in(v, base, len, pre, seek, fits));
    }
    let (a, s) = smoothed(v, base, len, pre, near, l, level)?;
    let edges = trigger_edges(&s, level, hyst);
    let d = |e: &Edge| (a as f64 + e.t - pre as f64).abs();
    let near = |ok: &dyn Fn(&Edge) -> bool| {
        edges.iter().filter(|e| ok(e) && fits(a as f64 + e.t)).min_by(|p, q| d(p).total_cmp(&d(q))).copied()
    };
    let want = near(&|e| either || e.rising == rising)?;
    let dist = d(&want);
    // out-of-band samples (they set both comparators) on both sides beyond the result (absolute indices)
    let (lo, hi) = (level - hyst, level + hyst);
    let out = |x: &f32| x.is_finite() && (*x > hi || *x < lo);
    let first = s.iter().position(out)? as f64 + a as f64;
    let last = s.iter().rposition(out)? as f64 + a as f64;
    if !(first < pre as f64 - dist && last > pre as f64 + dist) {
        return None;
    }
    let any = near(&|_| true).map(|e| Edge { t: a as f64 + e.t, ..e });
    Some((Some(a as f64 + want.t), any))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim;

    // Break it catches: a near window whose column follows another width than the panel's 1024 columns (the board's
    // played window keeps it as its margins), or one below a sample or above 256 samples.
    #[test]
    fn the_near_column_is_the_screen_over_1024_columns() {
        assert_eq!(near_col(62_500.0 / 15.0), 4, "1 ch 10 us/div, k 15");
        assert_eq!(near_col(31_250.0), 30);
        assert_eq!((near_col(0.5), near_col(1e9)), (1, 256));
        assert_eq!(near_span(near_col(62_500.0 / 15.0)), 128);
    }

    /// Frames of the guard corpus: name, samples.
    fn corpus() -> Vec<(String, Vec<f32>)> {
        let mut out = Vec::new();
        let n = 40_000;
        // fast square, slow square (edges over hundreds of samples), sine, each clean and noisy
        for (name, f, tr) in [("square", 1e5, 2e-8), ("slow-edge", 2e4, 4e-6), ("square-hf", 2e6, 1e-9)] {
            let p = sim::PulseTrain::square(f, -1.0, 1.0, tr);
            for noise in [0.0f32, 0.05, 0.4] {
                let mut v = sim::sample(|t| p.v(t), 3.3e-7, 1e-9, n);
                sim::add_noise(&mut v, noise, 7);
                out.push((format!("{} noise {}", name, noise), v));
            }
        }
        for noise in [0.0f32, 0.02, 0.3] {
            let mut v = sim::sample(|t| (t * 3.1e4 * std::f64::consts::TAU).sin(), 0.0, 1e-9, n);
            sim::add_noise(&mut v, noise, 11);
            out.push((format!("sine noise {}", noise), v));
        }
        // a not so clean logic signal (scaled to -1..1): ringing after each edge and noise of +-0.4
        let mut ring: Vec<f32> = (0..n)
            .map(|k| {
                let ph = k % 2000;
                let base: f32 = if ph < 1000 { -1.0 } else { 1.0 };
                let since = (ph % 1000) as f32;
                base - base.signum() * 0.5 * (-since / 40.0).exp() * (since / 6.0).cos()
            })
            .collect();
        sim::add_noise(&mut ring, 0.4, 13);
        out.push(("ringing logic noise 0.4".into(), ring));
        // runts: pulses to half height between full pulses
        let runt: Vec<f32> = (0..n)
            .map(|k| match (k / 500) % 4 {
                0 => 1.0,
                2 => 0.1,
                _ => -1.0,
            })
            .collect();
        out.push(("runts".into(), runt));
        let mut rp = sim::PulseTrain::square(1e5, -1.0, 1.0, 5e-8);
        (rp.every, rp.special) = (3, sim::Pulse { width: 5e-6, height: 0.45 });
        let mut v = sim::sample(|t| rp.v(t), 1.1e-6, 1e-9, n);
        sim::add_noise(&mut v, 0.03, 5);
        out.push(("runt-train".into(), v));
        // quantised like decoded ADC words: many samples exactly on the level
        let q: Vec<f32> = (0..n).map(|k| ((k as f32 / 900.0).sin() * 40.0).round() / 40.0).collect();
        out.push(("quantised".into(), q));
        // flat with a single glitch, and constant: no edge at all
        let mut g = vec![0.0f32; n];
        g[n / 2 + 37] = 1.0;
        out.push(("glitch".into(), g));
        out.push(("flat".into(), vec![0.25f32; n]));
        out
    }

    fn same(a: (Option<f64>, Option<Edge>), b: (Option<f64>, Option<Edge>)) -> bool {
        let t = |x: Option<f64>, y: Option<f64>| match (x, y) {
            (None, None) => true,
            (Some(x), Some(y)) => (x - y).abs() < 1e-6,
            _ => false,
        };
        t(a.0, b.0) && t(a.1.map(|e| e.t), b.1.map(|e| e.t)) && a.1.map(|e| e.rising) == b.1.map(|e| e.rising)
    }

    // Break it catches: a near search that returns an edge the wide search would not (a closer edge it could not see,
    // an edge the comparator only decides outside the near window, a different edge of either direction).
    #[test]
    fn near_first_equals_the_wide_search() {
        let (mut cases, mut hits) = (0, 0);
        for (name, v) in corpus() {
            // anywhere, and where the hardware puts it: on or next to an edge
            let at_edges = trigger_edges(&v, 0.0, 0.1)
                .into_iter()
                .map(|e| e.t as usize)
                .filter(|&t| t > 300 && t < v.len() - 300)
                .step_by(7)
                .take(12);
            let pres: Vec<usize> =
                (300..v.len() - 300).step_by(4999).chain(at_edges.flat_map(|t| [t, t + 3, t - 40])).collect();
            for pre in pres {
                for (l, span) in [(1, 600), (4, 2000), (16, 9000), (62, 19_000)] {
                    for hyst in [0.0f32, 0.06, 0.3] {
                        // -0.97: next to the low rail, where noise moves around the level but never arms a rising edge
                        for level in [0.0f32, 0.3, -0.5, -0.97] {
                            for (rising, either) in [(true, false), (false, false), (true, true)] {
                                let fits_all = |_: f64| true;
                                let lo = pre as f64 - 50.0;
                                let fits_some = |t: f64| t >= lo;
                                let w =
                                    edge_smooth(&v, pre, EdgeSeek::new(level, hyst, rising, either, span, l), fits_all);
                                let n = edge_smooth_near(
                                    &v,
                                    pre,
                                    EdgeSeek::new(level, hyst, rising, either, span, l),
                                    fits_all,
                                );
                                assert!(
                                    same(w, n),
                                    "{} pre {} l {} hyst {} level {} {:?}/{}: wide {:?} near {:?}",
                                    name,
                                    pre,
                                    l,
                                    hyst,
                                    level,
                                    rising,
                                    either,
                                    w,
                                    n
                                );
                                let w = edge_smooth(
                                    &v,
                                    pre,
                                    EdgeSeek::new(level, hyst, rising, either, span, l),
                                    fits_some,
                                );
                                let n = edge_smooth_near(
                                    &v,
                                    pre,
                                    EdgeSeek::new(level, hyst, rising, either, span, l),
                                    fits_some,
                                );
                                assert!(same(w, n), "{} (fits) pre {} l {}: wide {:?} near {:?}", name, pre, l, w, n);
                                cases += 2;
                                hits += edge_near_window(
                                    &v,
                                    0,
                                    v.len(),
                                    pre,
                                    EdgeSeek::new(level, hyst, rising, either, span, l),
                                    fits_all,
                                )
                                .is_some() as usize;
                            }
                        }
                    }
                }
            }
        }
        // the near search must answer a fair share by itself, or it only costs time
        println!("{} cases, the near search answered {}", cases / 2, hits);
        assert!(cases > 10_000 && hits * 5 > cases / 2, "{} cases, near answered {}", cases / 2, hits);
    }

    // Break it catches: a near result accepted although a closer wide edge depends on what lies before the near
    // window: the comparator was armed (or not) by a sample the near window does not see
    #[test]
    fn near_first_falls_back_when_the_window_cannot_decide() {
        let pre = 1000;
        // +1 long before, then just above the level (inside the band) into the near window, a falling crossing at
        // pre - 20 that only the history armed, -1 from pre + 5, a rising edge far away at pre + 200
        let armed_before: Vec<f32> = (0..6000)
            .map(|k| {
                if k < pre - 300 {
                    1.0
                } else if k < pre - 20 {
                    0.05
                } else if k < pre + 5 {
                    -0.05
                } else if k < pre + 200 {
                    -1.0
                } else {
                    1.0
                }
            })
            .collect();
        // -1, then just below the level from pre - 200, a rising crossing at pre - 75 inside the band, +1 from pre - 60,
        // falling at pre + 79
        let early: Vec<f32> = (0..6000)
            .map(|k| {
                if k < pre - 200 {
                    -1.0
                } else if k < pre - 75 {
                    -0.05
                } else if k < pre - 60 {
                    0.05
                } else if k < pre + 79 {
                    1.0
                } else {
                    -1.0
                }
            })
            .collect();
        for (v, rising) in [(armed_before, false), (early, true)] {
            let wide = edge_smooth(&v, pre, EdgeSeek::new(0.0, 0.3, true, true, 4000, 1), |_| true);
            assert!(wide.1.is_some_and(|e| e.rising == rising), "{:?}", wide);
            assert!(
                edge_near_window(&v, 0, v.len(), pre, EdgeSeek::new(0.0, 0.3, true, true, 4000, 1), |_| true).is_none()
            );
            assert!(same(wide, edge_smooth_near(&v, pre, EdgeSeek::new(0.0, 0.3, true, true, 4000, 1), |_| true)));
        }
    }

    // Break it catches (the AC and LF-reject trigger path): a search within the near window answered other than the
    // wide search on the whole frame (in any bit), or not from the window the codes path decodes
    #[test]
    fn a_span_within_the_near_window_is_answered_from_the_window() {
        let (mut cases, mut found) = (0, 0);
        for (name, v) in corpus() {
            for pre in (300..v.len() - 300).step_by(1733) {
                for l in [1, 4, 16, 62] {
                    for (span, level) in [(near_span(l), 0.0f32), (near_span(l) / 3, 0.3), (near_span(l), -0.97)] {
                        for (rising, either) in [(true, false), (false, false), (true, true)] {
                            let seek = EdgeSeek::new(level, 0.06, rising, either, span, l);
                            let (a, b) = near_window(pre, v.len(), seek);
                            let wide = edge_smooth(&v, pre, seek, |_| true);
                            let near = edge_near_window(&v[a..b], a, v.len(), pre, seek, |_| true);
                            assert!(
                                near == Some(wide),
                                "{} pre {} l {} span {}: {:?} {:?}",
                                name,
                                pre,
                                l,
                                span,
                                wide,
                                near
                            );
                            found += wide.0.is_some() as usize;
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert!(cases > 3000 && found * 10 > cases, "{} cases, {} edges", cases, found);
    }

    /// Reference timing (run with --ignored --nocapture): near-first vs the wide search at 12.5 k and 100 k points with
    /// the edge at the hardware point.
    #[test]
    #[ignore]
    fn near_first_is_much_cheaper_at_the_hardware_point() {
        for (n, l) in [(12_500usize, 12usize), (100_000, 100)] {
            let p = sim::PulseTrain::square(1e6 / (n as f64 / 1000.0), -1.0, 1.0, 1e-9);
            let mut v = sim::sample(|t| p.v(t), -(n as f64) / 2.0 * 1e-9, 1e-9, n);
            sim::add_noise(&mut v, 0.05, 3);
            let pre = n / 2;
            let (span, reps) = (n / 2, 2000);
            let t0 = std::time::Instant::now();
            let mut acc = 0.0;
            for _ in 0..reps {
                acc +=
                    edge_smooth(std::hint::black_box(&v), pre, EdgeSeek::new(0.0, 0.06, true, false, span, l), |_| {
                        true
                    })
                    .0
                    .unwrap_or(0.0);
            }
            let wide = t0.elapsed();
            let t0 = std::time::Instant::now();
            for _ in 0..reps {
                acc -= edge_smooth_near(
                    std::hint::black_box(&v),
                    pre,
                    EdgeSeek::new(0.0, 0.06, true, false, span, l),
                    |_| true,
                )
                .0
                .unwrap_or(0.0);
            }
            let near = t0.elapsed();
            let r = near.as_secs_f64() / wide.as_secs_f64();
            println!(
                "{} points: wide {:?}, near-first {:?} per frame, ratio {:.3} ({})",
                n,
                wide / reps,
                near / reps,
                r,
                acc
            );
            assert!(r <= 0.2, "near/wide {:.3}", r);
        }
    }
}
