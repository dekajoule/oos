// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Zoomed line pixels and weighted Dots from the same immutable native record.

use oos_dsp::codes::{volt, Scale};
use oos_dsp::columns::{column_spans, deposit_dots, Codes, Projection, Spans};

const WIDTH: usize = 17;
const HEIGHT: usize = 13;
const SCALE: Scale = Scale { zero: 32, per_code: 0.25, offset: 0.5 };
const STRIDE: usize = 4;

// Forward projection, independent of the production inverse column boundaries and extrema reduction.
fn reference(codes: Codes<'_>, map: Projection, weight: u16, lines: &mut [bool], dots: &mut [u16]) {
    let mut previous = None;
    for (sample, &code) in codes.words.iter().skip(codes.lane).step_by(codes.stride).enumerate() {
        let x = ((sample as f64 - map.ti) * map.x_per_sample + map.x0).floor() as i32;
        let y = (volt(code, SCALE) * map.y_per_volt + map.y0).round() as i32;
        if (0..WIDTH as i32).contains(&x) {
            let join = previous.unwrap_or(y);
            for row in y.min(join).max(0)..=y.max(join).min(HEIGHT as i32 - 1) {
                lines[row as usize * WIDTH + x as usize] = true;
            }
            if (0..HEIGHT as i32).contains(&y) {
                let cell = &mut dots[y as usize * WIDTH + x as usize];
                *cell = cell.saturating_add(weight);
            }
        }
        // A sample off the left edge still joins the next sample if it is visible.
        previous = Some(y);
    }
}

#[test]
fn zoom_windows_preserve_line_pixels_and_dot_weights() {
    // One deterministic capture with repeated codes, steep transitions, clipped rows and distinct lanes.
    // The final group is short: only lanes 0 and 1 contain its sample.
    let words: Vec<u16> = (0..95 * STRIDE + 2)
        .map(|i| {
            let (sample, lane) = (i / STRIDE, i % STRIDE);
            if sample % 4 == 0 {
                28 + lane as u16 * 3
            } else {
                ((sample / 3 * 19 + lane * 11) % 65) as u16
            }
        })
        .collect();
    for lane in 0..STRIDE {
        let codes = Codes { words: &words, stride: STRIDE, lane };
        // Relative to a quarter-pixel overview, these are integer and fractional zoom factors,
        // including sparse views. Dyadic coordinates give exact boundary positions in both projections.
        for zoom in [2.0, 3.5, 4.0, 5.5, 8.0] {
            // Left end (record begins within the window), interior (both edges clipped),
            // right end (including the partial final interleave group).
            for (ti, x0) in [(0.0, 2.25), (47.5, 8.0), (95.0, 11.25)] {
                for y_per_volt in [-1.5, 1.5] {
                    let map = Projection { ti, x0, x_per_sample: zoom * 0.25, y_per_volt, y0: 6.0 };
                    let mut spans = Spans::default();
                    assert!(column_spans(codes, map, WIDTH, HEIGHT, |code| volt(code, SCALE), &mut spans));
                    let mut lines = vec![false; WIDTH * HEIGHT];
                    for (i, &(top, bottom)) in spans.rows().iter().enumerate() {
                        for row in top..=bottom {
                            lines[row as usize * WIDTH + spans.first_column() + i] = true;
                        }
                    }
                    for weight in [37, 60_000] {
                        // Retain nonzero background weights, near saturation in alternating cells.
                        let mut dots: Vec<u16> =
                            (0..WIDTH * HEIGHT).map(|i| if i % 2 == 0 { 20 } else { u16::MAX - 13 }).collect();
                        let mut expected_dots = dots.clone();
                        let mut expected_lines = vec![false; WIDTH * HEIGHT];
                        reference(codes, map, weight, &mut expected_lines, &mut expected_dots);
                        assert!(expected_lines.iter().any(|&pixel| pixel));
                        assert_ne!(expected_dots, dots);
                        assert!(deposit_dots(codes, map, SCALE, WIDTH, HEIGHT, weight, &mut dots));
                        let context = (lane, zoom, map, weight);
                        assert_eq!(lines, expected_lines, "Lines {context:?}");
                        assert_eq!(dots, expected_dots, "Dots {context:?}");
                    }
                }
            }
        }
    }
}
