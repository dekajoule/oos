// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The column pass over native codes (`column_spans` for lines, `deposit_dots` for Dots) against the portable decode
//! path (ADR 0083): the same record decoded to volts first (`lane_volts_into`) and drawn from the f32 samples by a
//! per-column walk written here. Both sides take their column boundaries from `Projection::column_edge`; everything
//! after the boundaries (extremes, join, conversion, projection, rounding, clipping) is compared as whole planes,
//! untouched cells included.
//!
//! Records are seeded LE16 noise around a slow wave, 1 and 4 channels interleaved, at the sample densities of
//! 200 ns, 1 us and 10 us per division over ten divisions (1.25 GSa/s for one channel, 625 MSa/s for four). Extra
//! cases zoom in until columns hold no sample, and push the record off both sides and past the rows.

use oos_dsp::codes::{lane_volts_into, volt, Lane, Scale};
use oos_dsp::columns::{column_spans, deposit_dots, Codes, Projection, Spans};

const WIDTH: usize = 970;
const HEIGHT: usize = 448;
const WEIGHT: u16 = 24;
const DIVS: f64 = 10.0;

/// Seeded LCG noise of 12 bits plus a slow triangle, so columns see both spread and trend.
fn record(samples: usize, stride: usize, seed: u32) -> Vec<u8> {
    let mut s = seed;
    let mut bytes = Vec::with_capacity(2 * samples * stride);
    for i in 0..samples * stride {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let tri = (i / stride) % 4096;
        let tri = if tri < 2048 { tri } else { 4095 - tri };
        let code = (2048 + tri / 2 + ((s >> 20) as usize & 255)) as u16;
        bytes.extend_from_slice(&code.to_le_bytes());
    }
    bytes
}

fn words(bytes: &[u8]) -> Vec<u16> {
    bytes.as_chunks::<2>().0.iter().copied().map(u16::from_le_bytes).collect()
}

/// Lines from decoded volts: per column the extremes of its samples and of the sample before it, projected and
/// rounded, filled into the plane.
fn lines_from_volts(v: &[f32], m: Projection, width: usize, plane: &mut [u16]) {
    let Some(reached) = m.reached(v.len(), 0..width) else { panic!("non-finite projection {m:?}") };
    for c in reached {
        let (a, b) = (m.column_edge(c, v.len()), m.column_edge(c + 1, v.len()));
        if b <= a {
            continue;
        }
        let from = a.saturating_sub(1);
        let mn = v[from..b].iter().copied().fold(f32::INFINITY, f32::min);
        let mx = v[from..b].iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let (ya, yb) = (mn * m.y_per_volt + m.y0, mx * m.y_per_volt + m.y0);
        let r0 = (ya.min(yb).round() as i32).max(0);
        let r1 = (ya.max(yb).round() as i32).min(HEIGHT as i32 - 1);
        for r in r0..=r1 {
            plane[r as usize * width + c] = plane[r as usize * width + c].saturating_add(WEIGHT);
        }
    }
}

/// Dots from decoded volts: one weighted dot per sample in its column, none outside the rows.
fn dots_from_volts(v: &[f32], m: Projection, width: usize, plane: &mut [u16]) {
    let Some(reached) = m.reached(v.len(), 0..width) else { panic!("non-finite projection {m:?}") };
    for c in reached {
        for &x in &v[m.column_edge(c, v.len())..m.column_edge(c + 1, v.len())] {
            let row = (x * m.y_per_volt + m.y0).round();
            if row >= 0.0 && row < HEIGHT as f32 {
                let cell = &mut plane[row as usize * width + c];
                *cell = cell.saturating_add(WEIGHT);
            }
        }
    }
}

/// Lines from the column pass over codes, filled into the plane the same way.
fn lines_from_codes(codes: Codes<'_>, m: Projection, scale: Scale, spans: &mut Spans, width: usize, plane: &mut [u16]) {
    assert!(column_spans(codes, m, width, HEIGHT, |c| volt(c, scale), spans), "{m:?}");
    for (k, &(r0, r1)) in spans.rows().iter().enumerate() {
        let c = spans.first_column() + k;
        for r in r0..=r1 {
            plane[r as usize * width + c] = plane[r as usize * width + c].saturating_add(WEIGHT);
        }
    }
}

struct View {
    name: &'static str,
    /// Samples a channel has on screen.
    on_screen: f64,
    /// Samples of the record before the screen's left edge.
    ti: f64,
    x0: f64,
    y_per_volt: f32,
    y0: f32,
}

/// Samples on ten divisions at `per_div` seconds and `rate` samples per second.
fn screen(per_div: f64, rate: f64) -> f64 {
    per_div * DIVS * rate
}

fn views(channels: usize) -> Vec<View> {
    let rate = if channels == 1 { 1.25e9 } else { 625e6 };
    let v = |name, on_screen, ti, x0, y_per_volt, y0| View { name, on_screen, ti, x0, y_per_volt, y0 };
    let mut out = Vec::new();
    for (name, per_div) in [("200 ns/div", 200e-9), ("1 us/div", 1e-6), ("10 us/div", 10e-6)] {
        let n = screen(per_div, rate);
        out.push(v(name, n, 0.0, 0.0, -100.0, 224.0));
        out.push(v(name, n, n / 3.0, 0.0, 100.0, 224.0));
        // vertically clipped on both sides of the plane
        out.push(v(name, n, 0.0, 0.0, -900.0, 224.0));
        // horizontally clipped: the record starts left of the screen and ends inside it
        out.push(v(name, n, n * 0.75, -0.5, -100.0, 224.0));
    }
    // zoomed in so far that columns hold no sample: empty columns between dots and line segments
    out.push(v("zoom, empty columns", 400.0, 0.0, 0.0, -100.0, 224.0));
    out.push(v("zoom, empty columns, record starts inside", 300.0, -100.25, 0.0, 100.0, 224.0));
    out.push(v("all rows below the plane", 2500.0, 0.0, 0.0, -100.0, 2000.0));
    out
}

fn scales() -> [Scale; 4] {
    [
        Scale { zero: 2048, per_code: 1.0 / 2048.0, offset: 0.25 },
        Scale { zero: 2048, per_code: -1.0 / 1000.0, offset: 0.0 },
        Scale { zero: 2100, per_code: 0.0007, offset: -0.1 },
        Scale { zero: 2048, per_code: -0.0011, offset: 0.37 },
    ]
}

#[test]
fn column_pass_planes_equal_the_decode_path() {
    let mut spans = Spans::default();
    let mut volts = Vec::new();
    let mut seen_clipped = false;
    let mut seen_empty_column = false;
    for channels in [1, 4] {
        for view in views(channels) {
            // the record covers the screen plus a quarter, so most views end inside it and some past it
            let samples = (view.ti.max(0.0) + view.on_screen * 1.25).ceil() as usize;
            let bytes = record(samples, channels, 0x5eed + channels as u32);
            let w = words(&bytes);
            let m = Projection {
                ti: view.ti,
                x_per_sample: WIDTH as f64 / view.on_screen,
                x0: view.x0,
                y_per_volt: view.y_per_volt,
                y0: view.y0,
            };
            for lane in 0..channels {
                let scale = scales()[lane];
                let what = format!("{}, {channels} channel(s), lane {lane}, {m:?}", view.name);
                let codes = Codes { words: &w, stride: channels, lane };
                lane_volts_into(&bytes, Lane { stride: channels, word: lane }, 0..samples, scale, &mut volts);

                let mut expected = vec![0u16; WIDTH * HEIGHT];
                let mut got = vec![0u16; WIDTH * HEIGHT];
                lines_from_volts(&volts, m, WIDTH, &mut expected);
                lines_from_codes(codes, m, scale, &mut spans, WIDTH, &mut got);
                assert!(expected == got, "lines differ: {what}");
                seen_clipped |= spans.rows().iter().any(|&(r0, r1)| r0 == 0 || r1 as usize == HEIGHT - 1);
                seen_empty_column |= spans.sources().any(|s| s.samples.is_empty());

                let mut expected = vec![0u16; WIDTH * HEIGHT];
                let mut got = vec![0u16; WIDTH * HEIGHT];
                dots_from_volts(&volts, m, WIDTH, &mut expected);
                assert!(deposit_dots(codes, m, scale, WIDTH, HEIGHT, WEIGHT, &mut got), "{what}");
                assert!(expected == got, "Dots differ: {what}");
            }
        }
    }
    assert!(seen_clipped && seen_empty_column, "the cases must reach clipped and empty columns");
}

/// Exercise full decode equality on small and single-column records, including a dense column
/// whose decoded dots saturate from a clear plane.
#[test]
fn degenerate_shapes_and_saturation_equal_the_decode_path() {
    let mut spans = Spans::default();
    let mut volts = Vec::new();
    for channels in [1, 4] {
        for (count, width) in [(0, WIDTH), (1, WIDTH), (0, 1), (1, 1), (4096, 1)] {
            let bytes = record(count, channels, 0x5eed);
            let w = words(&bytes);
            let m = Projection {
                ti: 0.0,
                x_per_sample: width as f64 / count.max(1) as f64,
                x0: 0.0,
                y_per_volt: 0.1,
                y0: 224.0,
            };
            for lane in 0..channels {
                let scale = scales()[lane];
                let codes = Codes { words: &w, stride: channels, lane };
                lane_volts_into(&bytes, Lane { stride: channels, word: lane }, 0..count, scale, &mut volts);
                assert_eq!(volts.len(), count);
                let what = format!("{count} samples, width {width}, {channels} channel(s), lane {lane}");

                let initial = vec![0u16; width * HEIGHT];
                let mut expected = initial.clone();
                let mut got = initial.clone();
                lines_from_volts(&volts, m, width, &mut expected);
                lines_from_codes(codes, m, scale, &mut spans, width, &mut got);
                assert_eq!(expected != initial, count != 0, "lines reference: {what}");
                assert!(expected == got, "lines differ: {what}");

                let mut expected = initial.clone();
                let mut got = initial.clone();
                dots_from_volts(&volts, m, width, &mut expected);
                assert_eq!(expected != initial, count != 0, "dots reference: {what}");
                if count == 4096 {
                    assert!(expected.contains(&u16::MAX), "reference must saturate: {what}");
                }
                assert!(deposit_dots(codes, m, scale, width, HEIGHT, WEIGHT, &mut got), "{what}");
                assert!(expected == got, "dots differ: {what}");
            }
        }
    }
}
