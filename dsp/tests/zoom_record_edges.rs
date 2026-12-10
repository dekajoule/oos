// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Sparse interpolated zoom grids at the record boundaries, before the display rasteriser.

use oos_dsp::codes::{Lane, Scale};
use oos_dsp::interp::{lanczos8_fixed, lanczos8_fixed_codes};

const WIDTH: usize = 33;
const HEIGHT: usize = 65;

// A test picture with one grid point per column. Join adjacent finite points, clip vertically,
// and break the trace at missing points. This is not the UI phosphor implementation.
fn picture(points: &[f32], gain: f32) -> Vec<bool> {
    let mut pixels = vec![false; points.len() * HEIGHT];
    let mut previous = None;
    for (x, &v) in points.iter().enumerate() {
        if !v.is_finite() {
            previous = None;
            continue;
        }
        let y = (32.0 + v * gain).round() as i32;
        let p = previous.unwrap_or(y);
        for row in p.min(y).max(0)..=p.max(y).min(HEIGHT as i32 - 1) {
            pixels[row as usize * points.len() + x] = true;
        }
        previous = Some(y);
    }
    pixels
}

#[test]
fn sparse_zoom_record_edges_match_decoded_volts() {
    for stride in [1, 2, 4] {
        // A partial final group, followed by an incomplete word, tests each lane's own endpoint.
        let words: Vec<u16> = (0..40 * stride + 1).map(|i| ((i * 2179 + i / stride * 139) % 4096) as u16).collect();
        let mut bytes: Vec<u8> = words.iter().flat_map(|code| code.to_le_bytes()).collect();
        bytes.push(0xff);
        for word in 0..stride {
            let lane = Lane { stride, word };
            for per_code in [0.00321, -0.00321] {
                let scale = Scale { zero: 2048, per_code, offset: 0.37 };
                // Decode independently from the known words, not via the native interpolation's lane reader.
                let decoded: Vec<_> = words
                    .iter()
                    .skip(word)
                    .step_by(stride)
                    .map(|&code| (i32::from(code) - i32::from(scale.zero)) as f32 * scale.per_code - scale.offset)
                    .collect();
                let last = (decoded.len() - 1) as f64;
                for (start, step, count) in [
                    (0.0, 0.25, WIDTH),        // starts at sample zero, crosses into the full kernel
                    (last - 8.0, 0.25, WIDTH), // ends exactly at the last sample
                    (-0.5, 0.25, WIDTH),       // blank columns before the record
                    (last - 7.5, 0.25, WIDTH), // blank columns after the record
                    (0.0, 1.0 / 32.0, WIDTH),  // a window one sample interval wide
                    (last - 1.0, 1.0 / 32.0, WIDTH),
                    (0.0, 0.25, 1), // exactly one grid point at either endpoint
                    (last, 0.25, 1),
                ] {
                    let mut expected = Vec::new();
                    let mut native = Vec::new();
                    lanczos8_fixed(&decoded, start, step, count, &mut expected);
                    lanczos8_fixed_codes(&bytes, lane, scale, start, step, count, &mut native).unwrap();
                    let context = (lane, scale, start, step, count);
                    assert_eq!(native.len(), count, "{context:?}");
                    assert_eq!(expected.len(), count, "{context:?}");
                    for (k, (&a, &b)) in native.iter().zip(&expected).enumerate() {
                        let x = start + k as f64 * step;
                        assert_eq!(b.is_finite(), (0.0..=last).contains(&x), "{context:?}, point {k}");
                        // Identical point bits imply identical input to any deterministic display rasteriser.
                        assert_eq!(a.to_bits(), b.to_bits(), "{context:?}, point {k}");
                    }
                    for gain in [-4.0, 4.0] {
                        let reference = picture(&expected, gain);
                        assert!(reference.iter().any(|&pixel| pixel), "{context:?}");
                        assert_eq!(picture(&native, gain), reference, "{context:?}, gain {gain}");
                    }
                }
            }
        }
    }
}
