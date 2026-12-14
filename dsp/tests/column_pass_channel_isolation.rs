// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! A channel's picture is independent of the other interleaved channels.

use oos_dsp::codes::{volt, Scale};
use oos_dsp::columns::{column_spans, deposit_dots, Codes, Projection, Spans};

const WIDTH: usize = 96;
const HEIGHT: usize = 64;
const SAMPLES: usize = 1024;
const WEIGHT: u16 = 24;

fn picture(words: &[u16], stride: usize, lane: usize, dots: bool) -> Vec<u16> {
    let codes = Codes { words, stride, lane };
    let projection =
        Projection { ti: 0.0, x_per_sample: WIDTH as f64 / SAMPLES as f64, x0: 0.0, y_per_volt: 20.0, y0: 32.0 };
    let scale = Scale { zero: 2048, per_code: 1.0 / 2048.0, offset: 0.0 };
    let mut plane = vec![0; WIDTH * HEIGHT];
    if dots {
        assert!(deposit_dots(codes, projection, scale, WIDTH, HEIGHT, WEIGHT, &mut plane));
    } else {
        let mut spans = Spans::default();
        assert!(column_spans(codes, projection, WIDTH, HEIGHT, |c| volt(c, scale), &mut spans));
        for (i, &(first, last)) in spans.rows().iter().enumerate() {
            for row in first..=last {
                plane[row as usize * WIDTH + spans.first_column() + i] += WEIGHT;
            }
        }
    }
    plane
}

#[test]
fn other_channels_do_not_change_the_plane() {
    for channels in [1, 2, 4] {
        for lane in 0..channels {
            let mut state = 0x5eed_u32;
            let mut first = Vec::new();
            let mut second = Vec::new();
            for _ in 0..SAMPLES {
                for channel in 0..channels {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let code = (state >> 20) as u16;
                    first.push(code);
                    second.push(if channel == lane { code } else { code ^ 0x0fff });
                }
            }
            for dots in [false, true] {
                let a = picture(&first, channels, lane, dots);
                let b = picture(&second, channels, lane, dots);
                assert!(a.iter().any(|&cell| cell != 0));
                assert_eq!(a, b, "channels={channels}, lane={lane}, dots={dots}");
            }
        }
    }
}
