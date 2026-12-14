// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::columns::{column_spans, diff_span, fold_packed_bands, Codes, Projection, Spans};

const WIDTH: usize = 9;
const HEIGHT: usize = 11;
const BAND_COLS: usize = 4;
const WEIGHT: u16 = 24;
const MAX_RECORDS: usize = (u16::MAX / WEIGHT) as usize;

fn volts(code: u16) -> f32 {
    f32::from(code) - 128.0
}

fn interleave(samples: impl IntoIterator<Item = u16>) -> Vec<u16> {
    samples.into_iter().flat_map(|code| [0, code, u16::MAX]).collect()
}

fn projection(x0: f64, x_per_sample: f64) -> Projection {
    Projection { ti: 0.0, x_per_sample, x0, y_per_volt: 1.0, y0: 0.0 }
}

/// Forward-project individual samples into columns, retaining the preceding
/// sample for a join even when it was off screen or skipped over columns.
fn add_record(map: &mut [u16], words: &[u16], m: Projection) {
    let mut columns = [(i32::MAX, i32::MIN); WIDTH];
    let mut previous = None;
    for (sample, group) in words.as_chunks::<3>().0.iter().enumerate() {
        let row = (volts(group[1]) * m.y_per_volt + m.y0).round() as i32;
        let x = ((sample as f64 - m.ti) * m.x_per_sample + m.x0).floor();
        if (0.0..WIDTH as f64).contains(&x) {
            let (lo, hi) = &mut columns[x as usize];
            let join = previous.unwrap_or(row);
            *lo = (*lo).min(row).min(join);
            *hi = (*hi).max(row).max(join);
        }
        previous = Some(row);
    }
    for (index, pixel) in map.iter_mut().enumerate() {
        let (lo, hi) = columns[index % WIDTH];
        if (lo..=hi).contains(&((index / WIDTH) as i32)) {
            *pixel = pixel.saturating_add(WEIGHT);
        }
    }
}

fn check_fold(
    initial: Vec<u16>,
    records: impl IntoIterator<Item = (Vec<u16>, Projection)>,
    expected_rows: std::ops::Range<usize>,
) -> Vec<u16> {
    let mut actual = initial.clone();
    let mut expected = initial;
    let mut acc = vec![0; WIDTH * (HEIGHT + 1)];
    let mut spans = Spans::default();
    let mut dirty = std::ops::Range { start: HEIGHT, end: 0 };
    for (words, m) in records {
        add_record(&mut expected, &words, m);
        assert!(column_spans(Codes { words: &words, stride: 3, lane: 1 }, m, WIDTH, HEIGHT, volts, &mut spans));
        for (x, &(first, last)) in (spans.first_column()..).zip(spans.rows()) {
            if first > last {
                continue;
            }
            let (first, last) = (first as usize, last as usize);
            let band_start = x / BAND_COLS * BAND_COLS;
            let band_width = BAND_COLS.min(WIDTH - band_start);
            let offset = band_start * (HEIGHT + 1);
            let band = &mut acc[offset..offset + band_width * (HEIGHT + 1)];
            diff_span(band, band_width, x - band_start, first, last, WEIGHT);
            dirty.start = dirty.start.min(first);
            dirty.end = dirty.end.max(last + 1);
        }
    }
    assert_eq!(dirty, expected_rows);
    fold_packed_bands(&mut actual, &mut acc, WIDTH, HEIGHT, BAND_COLS, dirty.clone()).unwrap();
    assert_eq!(actual, expected);
    assert!(acc.iter().all(|&diff| diff == 0));

    fold_packed_bands(&mut actual, &mut acc, WIDTH, HEIGHT, BAND_COLS, dirty).unwrap();
    assert_eq!(actual, expected);
    assert!(acc.iter().all(|&diff| diff == 0));
    actual
}

#[test]
fn dirty_rows_match_pixel_adds_for_sparse_and_clipped_records() {
    let records = (0..96).map(|record| {
        let samples = (0..9).map(|sample| 130 + (record * 7 + sample * 3) % 6);
        match record % 4 {
            0 => (interleave(samples), projection(-2.0, 0.5)),
            1 => (interleave(samples), projection(2.0, 2.0)),
            2 => (interleave(samples), projection(-20.0, 1.0)),
            _ => (interleave([200; 9]), projection(0.0, 1.0)),
        }
    });
    let initial: Vec<_> = (0..WIDTH * HEIGHT).map(|index| index as u16).collect();
    let actual = check_fold(initial.clone(), records, 2..8);
    assert!((7..actual.len()).step_by(WIDTH).all(|index| actual[index] == initial[index]));
    assert!(actual[2 * WIDTH + 8] > initial[2 * WIDTH + 8]);
}

#[test]
fn maximum_weight_fold_matches_pixel_adds_with_full_height_noise() {
    let total = MAX_RECORDS as u32 * u32::from(WEIGHT);
    assert!(total <= u32::from(u16::MAX));
    assert!(total + u32::from(WEIGHT) > u32::from(u16::MAX));

    let records = (0..MAX_RECORDS).map(|record| {
        let samples = (0..WIDTH).flat_map(|column| {
            let noise = ((record + column * 7) % 31) as u16;
            [noise, 200 + noise]
        });
        (interleave(samples), projection(0.0, 0.5))
    });
    let initial = (0..WIDTH * HEIGHT).map(|index| if index % 2 == 0 { 0 } else { u16::MAX - WEIGHT }).collect();
    let actual = check_fold(initial, records, 0..HEIGHT);
    for (index, pixel) in actual.into_iter().enumerate() {
        assert_eq!(pixel, if index % 2 == 0 { total as u16 } else { u16::MAX });
    }
}
