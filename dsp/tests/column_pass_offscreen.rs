// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Offscreen and edge-touching Lines records against a per-record pixel reference.

use oos_dsp::columns::{column_spans, diff_span, fold_packed_bands, Codes, Projection, Spans};

const WIDTH: usize = 6;
const HEIGHT: usize = 5;
const WEIGHT: u16 = 7;

fn check(record: &[u16], y0: f32, expected_pixels: usize) {
    let projection = Projection { ti: 0.0, x_per_sample: 1.0, x0: 0.0, y_per_volt: 1.0, y0 };
    let mut reference = vec![3u16; WIDTH * HEIGHT];
    for column in 0..WIDTH {
        let a = projection.column_edge(column, record.len());
        let b = projection.column_edge(column + 1, record.len());
        if a == b {
            continue;
        }
        let samples = &record[a.saturating_sub(1)..b];
        let low = *samples.iter().min().unwrap() as i32 + y0 as i32;
        let high = *samples.iter().max().unwrap() as i32 + y0 as i32;
        for row in low.max(0)..=high.min(HEIGHT as i32 - 1) {
            reference[row as usize * WIDTH + column] += WEIGHT;
        }
    }
    assert_eq!(reference.iter().filter(|&&pixel| pixel != 3).count(), expected_pixels);

    let mut spans = Spans::default();
    assert!(column_spans(
        Codes { words: record, stride: 1, lane: 0 },
        projection,
        WIDTH,
        HEIGHT,
        |c| c as f32,
        &mut spans
    ));
    let mut direct = vec![3u16; WIDTH * HEIGHT];
    let mut differences = vec![0u16; WIDTH * (HEIGHT + 1)];
    for (index, &(first, last)) in spans.rows().iter().enumerate() {
        if first > last {
            continue;
        }
        let column = spans.first_column() + index;
        for row in first..=last {
            direct[row as usize * WIDTH + column] += WEIGHT;
        }
        diff_span(&mut differences, WIDTH, column, first as usize, last as usize, WEIGHT);
    }
    if expected_pixels == 0 {
        assert!(differences.iter().all(|&difference| difference == 0));
    }
    let mut folded = vec![3u16; WIDTH * HEIGHT];
    fold_packed_bands(&mut folded, &mut differences, WIDTH, HEIGHT, WIDTH, 0..HEIGHT).unwrap();
    assert_eq!(direct, reference);
    assert_eq!(folded, reference);
    assert!(differences.iter().all(|&difference| difference == 0));
}

#[test]
fn offscreen_records_leave_plane_and_differences_untouched() {
    check(&[1, 2, 1, 2, 1, 2], -3.0, 0);
    check(&[1, 2, 1, 2, 1, 2], 4.0, 0);
}

#[test]
fn records_touching_each_edge_deposit_reference_pixels() {
    check(&[1, 2, 1, 2, 1, 2], -2.0, WIDTH - 1);
    check(&[1, 2, 1, 2, 1, 2], 3.0, WIDTH);
}
