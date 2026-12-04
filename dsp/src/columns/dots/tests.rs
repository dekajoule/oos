// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

const SCALE: Scale = Scale { zero: 2048, per_code: 1.0 / 1024.0, offset: 0.0 };
const MAP: Projection = Projection { ti: 0.0, x_per_sample: 1.0, x0: 0.0, y_per_volt: -8.0, y0: 17.0 };

// The renderer's scalar Dots walk on decoded volts (fastdraw::deposit_dots_band).
fn deposit_volts(plane: &mut [u16], width: usize, height: usize, samples: &[f32], m: Projection, weight: u16) {
    let first_sample = |c: i64| {
        let sample = m.ti + (c as f64 - m.x0) / m.x_per_sample;
        (sample.ceil().max(0.0) as usize).min(samples.len())
    };
    let left = (((-m.ti) * m.x_per_sample + m.x0).floor() as i64).max(0);
    let right = (((samples.len() as f64 - m.ti) * m.x_per_sample + m.x0).ceil() as i64).min(width as i64);
    for column in left..right {
        for &sample in &samples[first_sample(column)..first_sample(column + 1)] {
            let row = (sample * m.y_per_volt + m.y0).round();
            if row >= 0.0 && row < height as f32 {
                let index = row as usize * width + column as usize;
                plane[index] = plane[index].saturating_add(weight);
            }
        }
    }
}

#[test]
fn every_code_matches_decoded_dots() {
    let samples: Vec<u16> = (0u32..4096).map(|i| ((i * 2053 + 73) & 4095) as u16).collect();
    for (stride, lane) in [(1, 0), (3, 1), (4, 3)] {
        // The odd multiplier visits every code in noisy order. End immediately after the final lane word.
        let mut words = vec![65535; (samples.len() - 1) * stride + lane + 1];
        for (i, &code) in samples.iter().enumerate() {
            words[i * stride + lane] = code;
        }
        let codes = Codes { words: &words, stride, lane };
        for scale in [SCALE, Scale { per_code: -0.0037, offset: 0.19, ..SCALE }] {
            let volts: Vec<f32> = samples.iter().map(|&code| volt(code, scale)).collect();
            for (width, height, m) in [
                (4096, 35, MAP),
                (101, 19, Projection { ti: 700.37, x_per_sample: 0.031, x0: 10.5, ..MAP }),
                (128, 24, Projection { ti: 4095.25, x_per_sample: 2.5, x0: 120.5, y_per_volt: 4.0, ..MAP }),
                (96, 7, Projection { y0: -0.5, y_per_volt: 0.0, ..MAP }),
                (96, 7, Projection { y0: 6.5, y_per_volt: 0.0, ..MAP }),
                (10, 7, Projection { x0: 20.0, ..MAP }),
            ] {
                for (weight, dirty) in [(0, true), (24, false), (24, true), (60_000, true)] {
                    let mut expected = vec![0; width * height];
                    if dirty {
                        for (i, cell) in expected.iter_mut().enumerate() {
                            *cell = u16::MAX - (i % 41) as u16;
                        }
                    }
                    let mut actual = expected.clone();
                    deposit_volts(&mut expected, width, height, &volts, m, weight);
                    assert!(deposit_dots(codes, m, scale, width, height, weight, &mut actual));
                    assert_eq!(
                        actual, expected,
                        "stride={stride} lane={lane} {scale:?} {m:?} weight={weight} dirty={dirty}"
                    );
                }
            }
        }
    }
}

#[test]
fn repeated_deposits_saturate_without_touching_other_cells() {
    let words = vec![SCALE.zero; 131_072];
    let mut codes = Codes { words: &words[..u16::MAX as usize - 2], stride: 1, lane: 0 };
    let m = Projection { x_per_sample: 1.0 / words.len() as f64, y0: 1.0, ..MAP };
    let mut plane = [123, 1, 456];
    assert!(deposit_dots(codes, m, SCALE, 1, 3, 1, &mut plane));
    assert_eq!(plane, [123, u16::MAX - 1, 456]);
    assert!(deposit_dots(codes, m, SCALE, 1, 3, 1, &mut plane));
    assert_eq!(plane, [123, u16::MAX, 456]);
    plane[1] = 0;
    codes.words = &words;
    assert!(deposit_dots(codes, m, SCALE, 1, 3, u16::MAX, &mut plane));
    assert_eq!(plane, [123, u16::MAX, 456]);
}

#[test]
fn empty_and_invalid_inputs_preserve_the_plane() {
    let empty = Codes { words: &[42], stride: 2, lane: 1 };
    let mut plane = [123];
    assert!(deposit_dots(empty, MAP, SCALE, 1, 1, 1, &mut plane));
    let codes = Codes { lane: 0, ..empty };
    assert!(deposit_dots(codes, MAP, SCALE, 0, 1, 1, &mut []));
    assert!(!deposit_dots(Codes { stride: 0, ..codes }, MAP, SCALE, 1, 1, 1, &mut plane));
    assert!(!deposit_dots(codes, MAP, SCALE, 2, 1, 1, &mut plane));
    assert!(!deposit_dots(codes, MAP, SCALE, usize::MAX, 2, 1, &mut plane));
    for m in [
        Projection { x_per_sample: -1.0, ..MAP },
        Projection { x_per_sample: f64::INFINITY, ..MAP },
        Projection { ti: f64::MAX, x_per_sample: 2.0, ..MAP },
        Projection { y0: f32::NAN, ..MAP },
    ] {
        assert!(!deposit_dots(codes, m, SCALE, 1, 1, 1, &mut plane));
    }
    assert_eq!(plane, [123]);
}

#[test]
fn conversion_rounds_before_projection_at_half_rows() {
    // 1.21 V lands on row 70.5 only when the volts are rounded to f32 before projecting. A fused
    // multiply-add keeps the extra precision and gives row 70.
    let scale = Scale { zero: 2048, per_code: 0.01, offset: 0.0 };
    let m = Projection { y_per_volt: 50.0, y0: 10.0, ..MAP };
    let mut plane = [0; 80];
    assert!(deposit_dots(Codes { words: &[2169], stride: 1, lane: 0 }, m, scale, 1, 80, 1, &mut plane));
    let mut expected = [0; 80];
    expected[71] = 1;
    assert_eq!(plane, expected);
}
