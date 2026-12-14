// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Equal-weight, sample-aligned record averaging: sum the native codes and scale once, versus decoding each record
//! and averaging its f32 samples. This does not cover exponential weighting or trigger-phase interpolation.

use oos_dsp::codes::{lane_volts_into, Lane, Scale};

const SAMPLES: usize = 19;

fn check(n: usize, lane: Lane, scale: Scale) {
    let mut sums = [0u32; SAMPLES];
    let mut reference = [0.0f32; SAMPLES];
    let mut decoded = Vec::new();
    let mut bytes = Vec::new();
    let mut seed = 0x9e37_79b9u32;
    for record in 0..n {
        bytes.clear();
        for i in 0..SAMPLES {
            for word in 0..lane.stride {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let code = if word == lane.word {
                    match i {
                        0 => 0,
                        1 => u16::MAX,
                        2 => scale.zero,
                        3 => {
                            if record % 2 == 0 {
                                0
                            } else {
                                u16::MAX
                            }
                        }
                        4 => scale.zero - 1,
                        5 => scale.zero + 1,
                        _ => (seed >> 16) as u16,
                    }
                } else {
                    (seed >> 16) as u16
                };
                bytes.extend_from_slice(&code.to_le_bytes());
            }
            // Even at N=1024 the largest sum is 1024*65535 < 2^26.
            sums[i] += u32::from(lane.code(&bytes, i));
        }
        lane_volts_into(&bytes, lane, 0..SAMPLES, scale, &mut decoded);
        for (sum, &v) in reference.iter_mut().zip(&decoded) {
            *sum += v;
        }
    }
    assert_eq!(sums[0], 0);
    assert_eq!(sums[1], n as u32 * u32::from(u16::MAX));
    assert_eq!(sums[2], n as u32 * u32::from(scale.zero));

    // A bounds the exact product of a code difference and per_code; B bounds its voltage.
    // For f32 unit roundoff u, decoding costs at most D = u*A + u*(B+u*A) per sample.
    // The mean of decoded samples inherits at most D. Summing N f32 values then dividing
    // costs at most gamma(N)*(B+D), where gamma(k)=k*u/(1-k*u) (N-1 adds and one divide).
    // Centering the integer sum is exact; dividing, multiplying and subtracting in f64
    // costs at most 8*f64::EPSILON*B, including cancellation. The operands in these cases
    // are finite and either normal or zero; tiny exact cancellation is also harmless.
    // This absolute bound remains valid for means near zero, unlike relative tolerance.
    let a = f64::from(scale.zero.max(u16::MAX - scale.zero)) * f64::from(scale.per_code).abs();
    let b = a + f64::from(scale.offset).abs();
    let u = f64::from(f32::EPSILON) / 2.0;
    let d = u * (a + b + u * a);
    let nu = n as f64 * u;
    let bound = d + nu / (1.0 - nu) * (b + d) + 8.0 * f64::EPSILON * b;
    for (i, (&sum, &decoded_sum)) in sums.iter().zip(&reference).enumerate() {
        let centered = i64::from(sum) - n as i64 * i64::from(scale.zero);
        let native_mean = centered as f64 / n as f64 * f64::from(scale.per_code) - f64::from(scale.offset);
        let decoded_mean = f64::from(decoded_sum / n as f32);
        assert!(
            (native_mean - decoded_mean).abs() <= bound,
            "N={n}, lane={lane:?}, scale={scale:?}, sample={i}: {native_mean} vs {decoded_mean}, bound {bound}"
        );
    }
}

#[test]
fn integer_record_average_matches_decoded_f32() {
    for n in [1, 2, 7, 64, 1024] {
        for lane in [Lane { stride: 1, word: 0 }, Lane { stride: 4, word: 3 }] {
            for per_code in [0.001, -0.001] {
                for offset in [0.0, 0.25, 10000.0] {
                    check(n, lane, Scale { zero: 32768, per_code, offset });
                }
            }
        }
    }
}
