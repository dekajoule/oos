// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Reference pictures for the shared column pass (ADR 0083, ADR 0098), pinned before draw step 4.
//!
//! The expected results come from one per-sample oracle that never calls `first`-style boundary inversion, the
//! extrema kernel or another run of the tested functions. Every sample is placed in its own column with
//! `floor((k - ti) * x_per_sample + x0)`. All horizontal geometry uses powers of two and dyadic offsets, so that
//! product, the sum and the inverse projection are exact in f64 and no sample sits on an ambiguous boundary.
//! Vertical scales are exact in f32 as well. The oracle repeats the renderer's rounding order on purpose
//! (convert, scale and offset, then round half away from zero), because that order is the contract.
//!
//! Scope: native u16 words (`Codes`). This does not cover native u8 records. Lines join a column to the sample
//! before its first sample; Dots never join. Non-finite inputs, unreachable heights and allocation failure are
//! out of scope here. The Spans and Dots reference results are compared as whole maps, untouched cells included.

use oos_dsp::codes::{volt, Scale};
use oos_dsp::columns::{column_spans, deposit_dots, Codes, Projection, Spans};

const ZERO: u16 = 32768;
const EMPTY: (i16, i16) = (i16::MAX, i16::MIN);

/// Lane `lane` of an interleaved record of `len` words. A deterministic wobble with plateaus, so columns see
/// repeated codes, steps and flat runs.
fn record(len: usize) -> Vec<u16> {
    (0..len)
        .map(|i| {
            let wobble = (i * i * 5 + i * 3) % 31;
            let plateau = if (i / 12) % 3 == 1 { 7 } else { wobble };
            (ZERO as i32 + plateau as i32 - 15) as u16
        })
        .collect()
}

struct Case {
    name: &'static str,
    len: usize,
    stride: usize,
    lane: usize,
    m: Projection,
    width: usize,
    height: usize,
}

fn proj(ti: f64, x_per_sample: f64, x0: f64, y_per_volt: f32, y0: f32) -> Projection {
    Projection { ti, x_per_sample, x0, y_per_volt, y0 }
}

fn cases() -> Vec<Case> {
    let c = |name, len, stride, lane, m, width, height| Case { name, len, stride, lane, m, width, height };
    vec![
        c("dense, two samples per column", 64, 1, 0, proj(0.0, 0.5, 0.0, 1.0, 12.0), 40, 24),
        c("ragged group, lane 1 has one more sample", 32, 3, 1, proj(1.5, 0.5, 2.0, 1.0, 12.0), 24, 24),
        c("ragged group, lane 2 has one less sample", 32, 3, 2, proj(1.5, 0.5, 2.0, 1.0, 12.0), 24, 24),
        c("sparse, empty columns between samples", 20, 2, 1, proj(0.25, 2.0, 1.0, 1.0, 12.0), 64, 24),
        c("clipped left, samples before the view serve as joins", 80, 1, 0, proj(20.0, 1.0, 0.0, 1.0, 12.0), 40, 24),
        c("clipped left and right", 96, 4, 3, proj(5.5, 0.5, -3.0, 1.0, 12.0), 8, 24),
        c("clipped right, view ends inside the record", 80, 1, 0, proj(0.0, 1.0, 3.0, 1.0, 12.0), 50, 24),
        c("vertical clipping both sides", 64, 2, 0, proj(0.0, 0.5, 0.0, 4.0, 12.0), 16, 24),
        c("vertical clipping, all rows below", 64, 1, 0, proj(0.0, 0.5, 0.0, 1.0, 100.0), 32, 24),
        c("record starts right of the view", 40, 1, 0, proj(-100.0, 1.0, 0.0, 1.0, 12.0), 50, 24),
        c("record ends left of the view", 40, 1, 0, proj(100.0, 1.0, 0.0, 1.0, 12.0), 50, 24),
        c("four samples per column, saturating cells", 128, 1, 0, proj(0.0, 0.25, 0.0, 0.5, 12.0), 32, 24),
    ]
}

fn scale() -> Scale {
    Scale { zero: ZERO, per_code: 0.25, offset: 0.5 }
}

/// The lane's samples in record order. Taken one word at a time.
fn lane_codes(words: &[u16], stride: usize, lane: usize) -> Vec<u16> {
    let mut out = Vec::new();
    let mut i = lane;
    while i < words.len() {
        out.push(words[i]);
        i += stride;
    }
    out
}

/// The column of sample `k`; negative left of the view.
fn column(m: Projection, k: usize) -> i64 {
    ((k as f64 - m.ti) * m.x_per_sample + m.x0).floor() as i64
}

fn volts(code: u16, s: Scale) -> f32 {
    // The same two roundings as `volt`, written out so the reference does not call it.
    (code as i32 - s.zero as i32) as f32 * s.per_code - s.offset
}

struct Expected {
    first_column: usize,
    rows: Vec<(i16, i16)>,
    /// Per reached column: its samples (first, count) and the join sample.
    sources: Vec<Option<(usize, usize, Option<usize>)>>,
}

fn expected_spans(codes: &[u16], case: &Case, s: Scale) -> Expected {
    let (m, width, height) = (case.m, case.width, case.height);
    let none = Expected { first_column: 0, rows: Vec::new(), sources: Vec::new() };
    if codes.is_empty() || width == 0 {
        return none;
    }
    let first = column(m, 0).max(0);
    let edge = ((codes.len() as f64 - m.ti) * m.x_per_sample + m.x0).ceil() as i64;
    let end = edge.min(width as i64);
    if end <= first {
        return none;
    }
    let mut rows = Vec::new();
    let mut sources = Vec::new();
    for col in first..end {
        let members: Vec<usize> = (0..codes.len()).filter(|&k| column(m, k) == col).collect();
        let Some(&start) = members.first() else {
            rows.push(EMPTY);
            sources.push(None);
            continue;
        };
        let join = start.checked_sub(1);
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for &k in members.iter().chain(join.iter()) {
            let v = volts(codes[k], s);
            lo = lo.min(v);
            hi = hi.max(v);
        }
        let (ya, yb) = (lo * m.y_per_volt + m.y0, hi * m.y_per_volt + m.y0);
        let top = (ya.min(yb).round() as i32).max(0);
        let bottom = (ya.max(yb).round() as i32).min(height as i32 - 1);
        rows.push(if top <= bottom { (top as i16, bottom as i16) } else { EMPTY });
        sources.push(Some((start, members.len(), join)));
    }
    Expected { first_column: first as usize, rows, sources }
}

fn expected_dots(codes: &[u16], case: &Case, s: Scale, weight: u16) -> Vec<u16> {
    let (m, width, height) = (case.m, case.width, case.height);
    let mut plane = vec![0u16; width * height];
    for (k, &code) in codes.iter().enumerate() {
        let col = column(m, k);
        if col < 0 || col >= width as i64 {
            continue;
        }
        let row = (volts(code, s) * m.y_per_volt + m.y0).round();
        if row >= 0.0 && row < height as f32 {
            let cell = &mut plane[row as usize * width + col as usize];
            *cell = cell.saturating_add(weight);
        }
    }
    plane
}

#[test]
fn volts_helper_matches_the_shared_conversion() {
    let s = scale();
    for code in [0u16, 1, ZERO - 1, ZERO, ZERO + 1, u16::MAX] {
        assert_eq!(volts(code, s), volt(code, s), "code {code}");
    }
}

#[test]
fn line_spans_match_the_per_sample_reference() {
    let s = scale();
    let mut spans = Spans::default();
    for case in cases() {
        let words = record(case.len);
        let lane = lane_codes(&words, case.stride, case.lane);
        let want = expected_spans(&lane, &case, s);
        let input = Codes { words: &words, stride: case.stride, lane: case.lane };
        assert!(column_spans(input, case.m, case.width, case.height, |c| volt(c, s), &mut spans), "{}", case.name);
        assert_eq!(spans.first_column(), want.first_column, "{}: first column", case.name);
        assert_eq!(spans.rows(), want.rows.as_slice(), "{}: rows", case.name);
        let got: Vec<_> = spans.sources().collect();
        assert_eq!(got.len(), want.sources.len(), "{}: reached columns", case.name);
        for (i, (g, w)) in got.iter().zip(&want.sources).enumerate() {
            match w {
                Some((start, count, join)) => {
                    assert_eq!(g.samples, *start..*start + *count, "{}: column {i} samples", case.name);
                    assert_eq!(g.join, *join, "{}: column {i} join", case.name);
                }
                None => {
                    assert!(g.samples.is_empty() && g.join.is_none(), "{}: column {i} must be empty", case.name)
                }
            }
        }
    }
}

#[test]
fn dots_planes_match_the_per_sample_reference() {
    let s = scale();
    for case in cases() {
        let words = record(case.len);
        let lane = lane_codes(&words, case.stride, case.lane);
        let input = Codes { words: &words, stride: case.stride, lane: case.lane };
        // Weight 1 counts deposits exactly. 0x4000 saturates after four deposits in one cell.
        for weight in [1u16, 0x4000, u16::MAX] {
            let want = expected_dots(&lane, &case, s, weight);
            let mut plane = vec![0u16; case.width * case.height];
            assert!(deposit_dots(input, case.m, s, case.width, case.height, weight, &mut plane), "{}", case.name);
            assert_eq!(plane, want, "{}: weight {weight}", case.name);
        }
    }
}

#[test]
fn saturation_is_reached_and_cells_stay_at_the_maximum() {
    let case = &cases()[11];
    let s = scale();
    let words = record(case.len);
    let lane = lane_codes(&words, case.stride, case.lane);
    let want = expected_dots(&lane, case, s, 0x4000);
    assert!(want.contains(&u16::MAX), "the case must saturate a cell");
    assert!(want.iter().any(|&v| v != 0 && v < u16::MAX), "the case must also leave partial cells");
    assert!(want.contains(&0));
}

#[test]
fn dots_deposit_over_an_existing_plane_saturating() {
    let case = &cases()[0];
    let s = scale();
    let words = record(case.len);
    let lane = lane_codes(&words, case.stride, case.lane);
    let input = Codes { words: &words, stride: case.stride, lane: case.lane };
    let mut plane = vec![u16::MAX - 1; case.width * case.height];
    assert!(deposit_dots(input, case.m, s, case.width, case.height, 1, &mut plane));
    let once = expected_dots(&lane, case, s, 1);
    for (i, (&got, &n)) in plane.iter().zip(&once).enumerate() {
        assert_eq!(got, (u16::MAX - 1).saturating_add(n), "cell {i}");
    }
}

#[test]
fn lines_join_and_dots_do_not() {
    // One row per code step (per_code 1, scale 1, offset 0). Column 1 holds only the second sample.
    let s = Scale { zero: ZERO, per_code: 1.0, offset: 0.0 };
    let words = [ZERO + 2, ZERO + 10];
    let m = proj(0.0, 1.0, 0.0, 1.0, 0.0);
    let input = Codes { words: &words, stride: 1, lane: 0 };
    let mut spans = Spans::default();
    assert!(column_spans(input, m, 2, 16, |c| volt(c, s), &mut spans));
    assert_eq!(spans.first_column(), 0);
    assert_eq!(spans.rows(), &[(2, 2), (2, 10)]);

    let mut plane = vec![0u16; 2 * 16];
    assert!(deposit_dots(input, m, s, 2, 16, 1, &mut plane));
    let mut want = vec![0u16; 2 * 16];
    want[2 * 2] = 1;
    want[10 * 2 + 1] = 1;
    assert_eq!(plane, want);
}
