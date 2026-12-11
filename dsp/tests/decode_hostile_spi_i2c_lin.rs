// SPDX-License-Identifier: GPL-2.0-or-later
//! Decoders must handle arbitrary and incomplete captures without overrunning their inputs.

use oos_dsp::decode::{i2c, lin, spi};

fn check(a: &[f32], b: &[f32], c: &[f32]) {
    // I2C can emit one packet per edge on either input.
    assert!(i2c(a, b, 0.0, 0.1).len() <= a.len() + b.len());
    for mode in 0..4 {
        for bits in [1, 8, 16, 32] {
            for msb in [false, true] {
                for (miso, cs) in [(None, None), (Some(c), None), (None, Some(c)), (Some(c), Some(c))] {
                    assert!(spi(a, b, miso, cs, mode, bits, msb, 0.0, 0.1, 20.0).len() <= a.len());
                }
            }
        }
    }
    assert!(lin(a, 1e-6, 19_200.0, 0.0, 0.1).len() <= a.len());
}

#[test]
fn hostile_empty_equal_and_truncated_captures_are_bounded() {
    for n in 0..=96 {
        for value in [-1.0, 0.0, 1.0, f32::NAN] {
            let a = vec![value; n];
            check(&a, &a[..n / 2], &a[..n / 3]);
        }
    }
}

#[test]
fn hostile_deterministic_noise_and_every_prefix_are_bounded() {
    let mut state = 0x1234_5678u32;
    let mut line = || -> Vec<f32> {
        (0..256)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                if state & 1 == 0 {
                    -1.0
                } else {
                    1.0
                }
            })
            .collect()
    };
    let (a, b, c) = (line(), line(), line());
    for n in 0..=a.len() {
        check(&a[..n], &b[..n / 2], &c[..n / 3]);
        check(&a[..n], &b[..n], &c[..n]);
    }
}
