// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Compare complete Lines planes for empty and single-sample records.

use oos_dsp::codes::{volt, Scale};
use oos_dsp::columns::{column_spans, Codes, Projection, Spans};

const WIDTH: usize = 17;
const HEIGHT: usize = 13;
const SCALE: Scale = Scale { zero: 32, per_code: 0.25, offset: 0.5 };

#[test]
fn degenerate_records_match_the_per_record_reference() {
    let mut seed = 0x7d31_9a25u32;
    let mut spans = Spans::default();
    for len in 0..=1 {
        for column in [0, WIDTH / 2, WIDTH - 1] {
            for stride in [1, 4] {
                for lane in 0..stride {
                    for y_per_volt in [-1.5, 1.5] {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let words = vec![24 + ((seed >> 24) % 17) as u16; len * stride];
                        let codes = Codes { words: &words, stride, lane };
                        let map =
                            Projection { ti: 0.0, x0: column as f64 + 0.25, x_per_sample: 2.0, y_per_volt, y0: 6.0 };
                        let mut expected = vec![false; WIDTH * HEIGHT];
                        for (sample, &code) in words.iter().skip(lane).step_by(stride).enumerate() {
                            let x = ((sample as f64 - map.ti) * map.x_per_sample + map.x0).floor() as i32;
                            let y = (volt(code, SCALE) * map.y_per_volt + map.y0).round() as i32;
                            if (0..WIDTH as i32).contains(&x) && (0..HEIGHT as i32).contains(&y) {
                                expected[y as usize * WIDTH + x as usize] = true;
                            }
                        }
                        assert!(column_spans(codes, map, WIDTH, HEIGHT, |code| volt(code, SCALE), &mut spans));
                        let mut actual = vec![false; WIDTH * HEIGHT];
                        for (i, &(top, bottom)) in spans.rows().iter().enumerate() {
                            for row in top..=bottom {
                                actual[row as usize * WIDTH + spans.first_column() + i] = true;
                            }
                        }
                        assert_eq!(expected.iter().filter(|&&pixel| pixel).count(), len);
                        assert_eq!(
                            actual, expected,
                            "len={len}, column={column}, stride={stride}, lane={lane}, map={map:?}"
                        );
                    }
                }
            }
        }
    }
}
