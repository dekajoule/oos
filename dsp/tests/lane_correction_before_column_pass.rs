// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! ADC offset correction commutes with affine decode for integer offsets on an exact dyadic scale, provided both
//! paths clamp to the same code rails. Fractional learnt offsets are rounded before the code correction; compared
//! with the unrounded voltage correction they differ by at most one code step (not necessarily the same pixel).
//! The picture contract uses the same rounded offsets on both sides, including at the rails.

use oos_dsp::codes::{lane_volts_into, volt, Lane, Scale};
use oos_dsp::columns::{column_spans, deposit_dots, Codes, Projection, Spans};
use oos_dsp::kernels::REFERENCE;

const W: usize = 96;
const H: usize = 64;
const WEIGHT: u16 = 17;
const PATTERN: [f32; 8] = [12.25, -7.75, 0.0, 4.5, -9.5, 1.0, -3.25, 6.75];

fn record(stride: usize, mut seed: u32) -> Vec<u16> {
    (0..251 * stride + stride - 1)
        .map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            match (i / stride) % 31 {
                0 => 0,
                1 => u16::MAX,
                _ => 32768 + ((seed >> 24) as u16) - 128,
            }
        })
        .collect()
}

fn corrected_volts(raw: &[u16], stride: usize, lane: usize, scale: Scale, offsets: &[f32; 8]) -> Vec<f32> {
    let bytes: Vec<u8> = raw.iter().flat_map(|w| w.to_le_bytes()).collect();
    let lane = Lane { stride, word: lane };
    let mut v = Vec::new();
    lane_volts_into(&bytes, lane, 0..lane.len(&bytes), scale, &mut v);
    let a = volt(0, scale);
    let b = volt(u16::MAX, scale);
    for (i, sample) in v.iter_mut().enumerate() {
        *sample = (*sample - offsets[i % 8] * scale.per_code).clamp(a.min(b), a.max(b));
    }
    v
}

fn reference_planes(v: &[f32], m: Projection) -> (Vec<u16>, Vec<u16>) {
    let mut lines = vec![0u16; W * H];
    let mut dots = lines.clone();
    let mut bounds = [(i32::MAX, i32::MIN); W];
    let mut last_column = i64::MIN;
    let row = |x: f32| (x * m.y_per_volt + m.y0).round() as i32;
    for (i, &sample) in v.iter().enumerate() {
        let c = ((i as f64 - m.ti) * m.x_per_sample + m.x0).floor() as i64;
        if (0..W as i64).contains(&c) {
            let c = c as usize;
            let r = row(sample);
            if (0..H as i32).contains(&r) {
                let cell = &mut dots[r as usize * W + c];
                *cell = cell.saturating_add(WEIGHT);
            }
            let join = if i > 0 && c as i64 != last_column { row(v[i - 1]) } else { r };
            bounds[c].0 = bounds[c].0.min(r).min(join);
            bounds[c].1 = bounds[c].1.max(r).max(join);
        }
        last_column = c;
    }
    for (c, (lo, hi)) in bounds.into_iter().enumerate() {
        for r in lo.max(0)..=hi.min(H as i32 - 1) {
            lines[r as usize * W + c] = WEIGHT;
        }
    }
    (lines, dots)
}

fn check_picture(raw: &[u16], stride: usize, lane: usize, scale: Scale, turn: usize) {
    let offsets = std::array::from_fn(|i| PATTERN[(i + turn) % 8].round() as i32);
    let mut words = raw.to_vec();
    (REFERENCE.correct_lane)(&mut words, stride, lane, &offsets);
    let v = corrected_volts(raw, stride, lane, scale, &offsets.map(|o| o as f32));
    for (i, (&w, &expected)) in words.iter().skip(lane).step_by(stride).zip(&v).enumerate() {
        assert_eq!(volt(w, scale), expected, "integer correction: stride {stride}, lane {lane}, sample {i}");
    }
    for (ti, x_per_sample) in [(0.0, 0.25), (17.5, 0.5), (3.25, 2.0)] {
        let m = Projection { ti, x_per_sample, x0: 0.0, y_per_volt: 2.0, y0: 32.0 };
        let (expected_lines, expected_dots) = reference_planes(&v, m);
        let codes = Codes { words: &words, stride, lane };
        let mut spans = Spans::default();
        assert!(column_spans(codes, m, W, H, |w| volt(w, scale), &mut spans));
        let mut lines = vec![0u16; W * H];
        for (i, &(lo, hi)) in spans.rows().iter().enumerate() {
            for r in lo..=hi {
                lines[r as usize * W + spans.first_column() + i] = WEIGHT;
            }
        }
        let mut dots = vec![0u16; W * H];
        assert!(deposit_dots(codes, m, scale, W, H, WEIGHT, &mut dots));
        assert!(expected_lines.contains(&WEIGHT) && expected_dots.contains(&WEIGHT));
        assert!(lines == expected_lines, "Lines: stride {stride}, lane {lane}, turn {turn}, {m:?}");
        assert!(dots == expected_dots, "Dots: stride {stride}, lane {lane}, turn {turn}, {m:?}");
    }
}

#[test]
fn rounded_correction_preserves_lines_and_dots() {
    for seed in [0x5eed, 0x1234_abcd] {
        for stride in [1, 2, 4] {
            let raw = record(stride, seed);
            for lane in 0..stride {
                for turn in 0..8 {
                    for per_code in [0.125, -0.125] {
                        check_picture(&raw, stride, lane, Scale { zero: 32768, per_code, offset: 0.5 }, turn);
                    }
                }
            }
        }
    }
}

#[test]
fn fractional_correction_is_within_one_code_step() {
    for stride in [1, 2, 4] {
        let raw = record(stride, 0x5eed);
        for lane in 0..stride {
            for turn in 0..8 {
                let offsets = std::array::from_fn(|i| PATTERN[(i + turn) % 8].round() as i32);
                let mut words = raw.clone();
                (REFERENCE.correct_lane)(&mut words, stride, lane, &offsets);
                let fractional = std::array::from_fn(|i| PATTERN[(i + turn) % 8]);
                for (i, (&before, &after)) in raw.iter().zip(&words).skip(lane).step_by(stride).enumerate() {
                    let exact = (before as f32 - fractional[i % 8]).clamp(0.0, u16::MAX as f32);
                    assert!((after as f32 - exact).abs() <= 1.0, "stride {stride}, lane {lane}, sample {i}");
                }
                for per_code in [0.125, -0.125, 0.0037, -0.0037] {
                    let scale = Scale { zero: 32768, per_code, offset: 0.5 };
                    let v = corrected_volts(&raw, stride, lane, scale, &fractional);
                    for (i, (&word, &expected)) in words.iter().skip(lane).step_by(stride).zip(&v).enumerate() {
                        assert!(
                            (volt(word, scale) - expected).abs() <= per_code.abs(),
                            "volts: stride {stride}, lane {lane}, sample {i}, {per_code}"
                        );
                    }
                }
            }
        }
    }
}
