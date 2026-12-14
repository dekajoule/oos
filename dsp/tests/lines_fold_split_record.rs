// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::columns::{band_spans, column_spans, diff_span, fold_packed_bands, Codes, Projection, Spans};
use std::ops::Range;

const HEIGHT: usize = 9;
const WEIGHT: u16 = 24;

fn volts(code: u16) -> f32 {
    f32::from(code) - 16.0
}

/// Each part is collected and folded independently, with its actual width and closing row.
fn fold(spans: &Spans, band: Range<usize>) -> Vec<u16> {
    let width = band.len();
    let mut differences = vec![0; width * (HEIGHT + 1)];
    for (column, &(first, last)) in (spans.first_column()..).zip(spans.rows()) {
        assert!(band.contains(&column));
        if first <= last {
            diff_span(&mut differences, width, column - band.start, first as usize, last as usize, WEIGHT);
        }
    }
    for column in 0..width {
        let sum = (column..differences.len()).step_by(width).map(|i| differences[i]).fold(0u16, u16::wrapping_add);
        assert_eq!(sum, 0, "unbalanced differences in global column {}", band.start + column);
    }
    let mut plane: Vec<u16> =
        (0..width * HEIGHT).map(|i| if (i / width).is_multiple_of(2) { 0 } else { u16::MAX - WEIGHT / 2 }).collect();
    fold_packed_bands(&mut plane, &mut differences, width, HEIGHT, width.max(1), 0..HEIGHT).unwrap();
    assert!(differences.iter().all(|&diff| diff == 0));
    plane
}

#[test]
fn lines_fold_is_invariant_at_every_column_boundary() {
    let mut spans = Spans::default();
    for stride in [1, 2, 4] {
        let words: Vec<u16> = (0..27 * stride).map(|i| ((i / stride * 7 + i % stride * 11) % 33) as u16).collect();
        for lane in 0..stride {
            let codes = Codes { words: &words, stride, lane };
            // Dense, sparse (joins across empty columns), clipped and fractional boundaries.
            for (x0, x_per_sample) in [(-2.5, 0.25), (0.5, 3.0), (-0.03, 2.03), (-100.0, 1.0)] {
                let m = Projection { ti: 0.0, x_per_sample, x0, y_per_volt: 1.0, y0: 4.0 };
                for width in [3, 7, 17] {
                    assert!(column_spans(codes, m, width, HEIGHT, volts, &mut spans));
                    let full = fold(&spans, 0..width);
                    for split in 0..=width {
                        let mut joined = vec![0; full.len()];
                        for band in [0..split, split..width] {
                            assert!(band_spans(codes, m, band.clone(), HEIGHT, volts, &mut spans));
                            let part = fold(&spans, band.clone());
                            for row in 0..HEIGHT {
                                joined[row * width + band.start..row * width + band.end]
                                    .copy_from_slice(&part[row * band.len()..(row + 1) * band.len()]);
                            }
                        }
                        assert_eq!(joined, full, "stride {stride}, lane {lane}, {m:?}, width {width}, split {split}");
                    }
                }
            }
        }
    }
}
