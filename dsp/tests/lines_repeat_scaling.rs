// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::columns::{column_spans, diff_span, fold_packed_bands, Codes, Projection, Spans};

const WIDTH: usize = 9;
const HEIGHT: usize = 11;
const BAND_COLS: usize = 4;
const WEIGHT: u16 = 24;
// Differences wrap in u16. Each fold must collect at most this many records;
// the destination plane saturates at u16::MAX (65,535), across folds.
const MAX_RECORDS: usize = (u16::MAX / WEIGHT) as usize;

fn plane(words: &[u16], spacing: f64, repeats: usize) -> Vec<u16> {
    let projection = Projection { ti: 0.0, x_per_sample: spacing, x0: 0.0, y_per_volt: 1.0, y0: 0.0 };
    let mut map = vec![0; WIDTH * HEIGHT];
    let mut acc = vec![0; WIDTH * (HEIGHT + 1)];
    let mut spans = Spans::default();
    let mut remaining = repeats;
    while remaining != 0 {
        let batch = remaining.min(MAX_RECORDS);
        for _ in 0..batch {
            assert!(column_spans(
                Codes { words, stride: 1, lane: 0 },
                projection,
                WIDTH,
                HEIGHT,
                f32::from,
                &mut spans,
            ));
            for (x, &(first, last)) in (spans.first_column()..).zip(spans.rows()) {
                if first > last {
                    continue;
                }
                let start = x / BAND_COLS * BAND_COLS;
                let width = BAND_COLS.min(WIDTH - start);
                let offset = start * (HEIGHT + 1);
                diff_span(
                    &mut acc[offset..offset + width * (HEIGHT + 1)],
                    width,
                    x - start,
                    first as usize,
                    last as usize,
                    WEIGHT,
                );
            }
        }
        fold_packed_bands(&mut map, &mut acc, WIDTH, HEIGHT, BAND_COLS, 0..HEIGHT).unwrap();
        assert!(acc.iter().all(|&diff| diff == 0));
        remaining -= batch;
    }
    map
}

#[test]
fn repeated_lines_scale_until_the_plane_saturates() {
    let records: [(&str, &[u16], f64); 4] = [
        ("flat", &[4; WIDTH], 1.0),
        ("dense varying", &[1, 3, 2, 6, 5, 9, 4, 7, 3, 2, 5, 8], 0.5),
        ("gap", &[2, 6, 3, 7, 1], 2.0),
        ("full height jump", &[0, HEIGHT as u16 - 1, 0], 1.0),
    ];
    for (name, words, spacing) in records {
        let single = plane(words, spacing, 1);
        assert!(single.contains(&WEIGHT), "{name}: no deposits");
        assert!(single.contains(&0), "{name}: no untouched cells");
        if name == "gap" {
            assert!((0..HEIGHT).all(|y| single[y * WIDTH + 1] == 0));
            assert!(single[2 * WIDTH + 2] > 0); // join across the gap
        }
        if name == "full height jump" {
            assert!((0..HEIGHT).all(|y| single[y * WIDTH + 1] == WEIGHT));
        }
        for k in (1..=8).chain([MAX_RECORDS - 1, MAX_RECORDS, MAX_RECORDS + 1, 2 * MAX_RECORDS + 1]) {
            let actual = plane(words, spacing, k);
            for (i, (&one, &pixel)) in single.iter().zip(&actual).enumerate() {
                let total = u32::from(one) * k as u32;
                let expected = total.min(u32::from(u16::MAX)) as u16;
                assert_eq!(pixel, expected, "{name}, k={k}, column={}, row={}", i % WIDTH, i / WIDTH);
            }
        }
    }
}
