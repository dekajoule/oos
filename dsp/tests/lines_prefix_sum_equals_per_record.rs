// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Step 7 of the draw pipeline: accumulate a whole step before folding, without changing any Lines pixel.

use oos_dsp::columns::{column_spans, diff_span, fold_packed_bands, Codes, Projection, Spans};

fn random(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(1664525).wrapping_add(1013904223);
    *state >> 8
}

fn compare(width: usize, height: usize, band_cols: usize, count: usize, weight: u16, empty: bool) {
    // The wrapping difference representation requires the sum at any pixel to fit in u16.
    assert!(count * usize::from(weight) <= usize::from(u16::MAX));
    let mut seed = 42;
    let mut reference: Vec<_> = (0..width * height).map(|_| random(&mut seed) as u16).collect();
    let mut folded = reference.clone();
    let mut differences = vec![0; width * (height + 1)];
    let mut spans = Spans::default();
    let mut dirty = height..0;
    for record in 0..count {
        let len = if empty || record % 7 == 0 { 0 } else { 1 + random(&mut seed) as usize % 97 };
        let words: Vec<_> = (0..len * 2).map(|_| (random(&mut seed) % 64) as u16).collect();
        let projection = Projection {
            ti: 0.0,
            x_per_sample: [0.25, 0.5, 1.0, 2.0][record % 4],
            x0: f64::from((random(&mut seed) % 21) as i32 - 10),
            y_per_volt: 1.0,
            y0: -16.0,
        };
        assert!(column_spans(
            Codes { words: &words, stride: 2, lane: 1 },
            projection,
            width,
            height,
            f32::from,
            &mut spans,
        ));
        for (column, &(first, last)) in (spans.first_column()..).zip(spans.rows()) {
            if first > last {
                continue;
            }
            let (first, last) = (first as usize, last as usize);
            // Reference: apply each record directly, without any difference arithmetic.
            for row in first..=last {
                let pixel = &mut reference[row * width + column];
                *pixel = pixel.saturating_add(weight);
            }

            let band_start = column / band_cols * band_cols;
            let band_width = band_cols.min(width - band_start);
            let offset = band_start * (height + 1);
            let band = &mut differences[offset..offset + band_width * (height + 1)];
            diff_span(band, band_width, column - band_start, first, last, weight);
            dirty.start = dirty.start.min(first);
            dirty.end = dirty.end.max(last + 1);
        }
    }
    if !empty && count > 1 {
        assert!(reference.contains(&u16::MAX), "case must exercise saturation");
        assert_ne!(folded, reference, "case must exercise a deposit");
    }
    fold_packed_bands(&mut folded, &mut differences, width, height, band_cols, dirty).unwrap();
    assert_eq!(folded, reference, "geometry {width}x{height}, band {band_cols}, records {count}");
    assert!(differences.iter().all(|&value| value == 0));
}

#[test]
fn random_records_fold_once() {
    for band_cols in [1, 4, 13] {
        compare(13, 19, band_cols, 127, 511, false);
    }
}

#[test]
fn single_column_and_saturated_records() {
    compare(1, 19, 1, 15, 4369, false);
    compare(13, 1, 4, 15, 4369, false);
}

#[test]
fn empty_records_and_empty_step() {
    compare(13, 19, 4, 32, 511, true);
    compare(13, 19, 4, 0, 511, true);
}
