// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Zoomed line pixels and weighted Dots from the same immutable native record.

use oos_dsp::codes::{lane_volts_into, volt, Lane, Scale};
use oos_dsp::columns::{column_spans, deposit_dots, Codes, Projection, Spans};

const WIDTH: usize = 17;
const HEIGHT: usize = 13;
const SCALE: Scale = Scale { zero: 32, per_code: 0.25, offset: 0.5 };
const STRIDE: usize = 4;

// Forward projection of the decoded samples, independent of the production inverse column boundaries and extrema
// reduction. A sample off the left edge still joins the next sample if it is visible.
fn reference(samples: &[f32], map: Projection, width: usize, weight: u16, lines: &mut [bool], dots: &mut [u16]) {
    let mut previous = None;
    for (sample, &volts) in samples.iter().enumerate() {
        let x = ((sample as f64 - map.ti) * map.x_per_sample + map.x0).floor() as i32;
        let y = (volts * map.y_per_volt + map.y0).round() as i32;
        if (0..width as i32).contains(&x) {
            let join = previous.unwrap_or(y);
            for row in y.min(join).max(0)..=y.max(join).min(HEIGHT as i32 - 1) {
                lines[row as usize * width + x as usize] = true;
            }
            if (0..HEIGHT as i32).contains(&y) {
                let cell = &mut dots[y as usize * width + x as usize];
                *cell = cell.saturating_add(weight);
            }
        }
        previous = Some(y);
    }
}

#[test]
fn zoom_windows_preserve_line_pixels_and_dot_weights() {
    // Stride 1 is one lane of plain samples; stride 4 has distinct lanes. Each record has repeated codes, steep
    // transitions and clipped rows, and its final group is short (stride 4: only lanes 0 and 1 hold its sample).
    for stride in [1, STRIDE] {
        let tail = stride.div_ceil(2);
        let words: Vec<u16> = (0..95 * stride + tail)
            .map(|i| {
                let (sample, lane) = (i / stride, i % stride);
                if sample % 4 == 0 {
                    28 + lane as u16 * 3
                } else {
                    ((sample / 3 * 19 + lane * 11) % 65) as u16
                }
            })
            .collect();
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        for lane in 0..stride {
            let codes = Codes { words: &words, stride, lane };
            let layout = Lane { stride, word: lane };
            let mut samples = vec![0.0; layout.len(&bytes)];
            let n = samples.len();
            lane_volts_into(&bytes, layout, 0..n, SCALE, &mut samples);
            // Relative to a quarter-pixel overview, these are integer and fractional zoom factors (spacings of 0.25,
            // 0.625 and 1.5 pixels among them), including sparse views. Dyadic coordinates give exact boundary
            // positions in both projections.
            for zoom in [1.0, 2.0, 2.5, 3.5, 4.0, 5.5, 6.0, 8.0] {
                // Left end (record begins within the window), interior (both edges clipped), right end (including
                // the partial final interleave group), and an interior window one column wide.
                for (ti, x0, width) in
                    [(0.0, 2.25, WIDTH), (47.5, 8.0, WIDTH), (95.0, 11.25, WIDTH), (20.125, 0.375, 1)]
                {
                    for y_per_volt in [-1.5, 1.5] {
                        let map = Projection { ti, x0, x_per_sample: zoom * 0.25, y_per_volt, y0: 6.0 };
                        let mut spans = Spans::default();
                        assert!(column_spans(codes, map, width, HEIGHT, |code| volt(code, SCALE), &mut spans));
                        let mut lines = vec![false; width * HEIGHT];
                        for (i, &(top, bottom)) in spans.rows().iter().enumerate() {
                            for row in top..=bottom {
                                lines[row as usize * width + spans.first_column() + i] = true;
                            }
                        }
                        for weight in [37, 60_000] {
                            // Retain nonzero background weights, near saturation in alternating cells.
                            let mut dots: Vec<u16> =
                                (0..width * HEIGHT).map(|i| if i % 2 == 0 { 20 } else { u16::MAX - 13 }).collect();
                            let mut expected_dots = dots.clone();
                            let mut expected_lines = vec![false; width * HEIGHT];
                            reference(&samples, map, width, weight, &mut expected_lines, &mut expected_dots);
                            let context = (stride, lane, zoom, width, map, weight);
                            assert!(expected_lines.iter().any(|&pixel| pixel), "{context:?}");
                            assert_ne!(expected_dots, dots, "{context:?}");
                            assert!(deposit_dots(codes, map, SCALE, width, HEIGHT, weight, &mut dots));
                            assert_eq!(lines, expected_lines, "Lines {context:?}");
                            assert_eq!(dots, expected_dots, "Dots {context:?}");
                        }
                    }
                }
            }
        }
    }
}
