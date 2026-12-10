// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Compare zoom pictures from native codes with a forward walk over decoded samples.

use oos_dsp::codes::{lane_volts_into, volt, Lane, Scale};
use oos_dsp::columns::{column_spans, deposit_dots, Codes, Projection, Spans};

const HEIGHT: usize = 19;
const SCALE: Scale = Scale { zero: 32, per_code: 0.25, offset: 0.5 };

// Walk decoded samples forward, including the join from just outside the left edge.
// Neither inverse column edges nor code extrema are used by this reference.
fn decoded_picture(samples: &[f32], map: Projection, width: usize) -> (Vec<bool>, Vec<u16>) {
    let mut lines = vec![false; width * HEIGHT];
    let mut dots = vec![0; width * HEIGHT];
    let mut previous = None;
    for (i, &sample) in samples.iter().enumerate() {
        let column = ((i as f64 - map.ti) * map.x_per_sample + map.x0).floor() as i32;
        let row = (sample * map.y_per_volt + map.y0).round() as i32;
        let join = previous.replace(row).unwrap_or(row);
        if column < 0 || column >= width as i32 {
            continue;
        }
        for y in row.min(join).max(0)..=row.max(join).min(HEIGHT as i32 - 1) {
            lines[y as usize * width + column as usize] = true;
        }
        if (0..HEIGHT as i32).contains(&row) {
            dots[row as usize * width + column as usize] += 1;
        }
    }
    (lines, dots)
}

#[test]
fn odd_zoom_edges_equal_decoded_picture() {
    for stride in [1, 4] {
        // Odd record length, distinct lanes, repeated values and clipped excursions.
        let words: Vec<u16> =
            (0..37 * stride).map(|i| [0, 27, 31, 35, 64, 29, 29][(i / stride + 2 * (i % stride)) % 7]).collect();
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        for lane in 0..stride {
            let layout = Lane { stride, word: lane };
            let mut decoded = vec![0.0; layout.len(&bytes)];
            let n = decoded.len();
            lane_volts_into(&bytes, layout, 0..n, SCALE, &mut decoded);
            let codes = Codes { words: &words, stride, lane };
            for x_per_sample in [0.25, 0.625, 1.5] {
                // Odd eighth-sample offsets place window boundaries between sample positions.
                // Cover an interior window, both record edges and a single-column interior window.
                for (ti, x0, width) in [(13.375, 0.125, 5), (0.0, 0.375, 5), (35.625, 3.125, 5), (19.125, 0.375, 1)] {
                    for y_per_volt in [-2.0, 2.0] {
                        let map = Projection { ti, x0, x_per_sample, y_per_volt, y0: 9.0 };
                        let (expected_lines, expected_dots) = decoded_picture(&decoded, map, width);
                        let mut spans = Spans::default();
                        let context = (stride, lane, width, map);
                        assert!(column_spans(codes, map, width, HEIGHT, |c| volt(c, SCALE), &mut spans), "{context:?}");
                        let mut lines = vec![false; width * HEIGHT];
                        for (offset, &(top, bottom)) in spans.rows().iter().enumerate() {
                            for row in top..=bottom {
                                lines[row as usize * width + spans.first_column() + offset] = true;
                            }
                        }
                        let mut dots = vec![0; width * HEIGHT];
                        assert!(deposit_dots(codes, map, SCALE, width, HEIGHT, 1, &mut dots), "{context:?}");
                        assert!(expected_lines.iter().any(|&pixel| pixel), "{context:?}");
                        assert_eq!(lines, expected_lines, "Lines {context:?}");
                        assert_eq!(dots, expected_dots, "Dots {context:?}");
                    }
                }
            }
        }
    }
}
