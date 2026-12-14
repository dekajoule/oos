// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::columns::{column_spans, diff_span, fold_packed_bands, Codes, Projection, Spans};

const SEED: u32 = 0x82aa_5517;
const COUNT: usize = 73;
const WIDTH: usize = 19;
const HEIGHT: usize = 17;
const EMPTY: (i16, i16) = (i16::MAX, i16::MIN);

fn volts(code: u16) -> f32 {
    f32::from(code) - 128.0
}

fn collect(words: &[u16], map: Projection, first_sample: usize, rows: &mut [(i16, i16)]) {
    // Include the predecessor in the right part for the Lines join, but do not
    // assign it a column of its own. Merge extrema before depositing weight:
    // one record contributes once per pixel, even across a split inside a column.
    let start = first_sample.saturating_sub(1);
    let mut spans = Spans::default();
    let local = Projection { ti: map.ti - start as f64, ..map };
    let codes = Codes { words: &words[start..], stride: 1, lane: 0 };
    assert!(column_spans(codes, local, WIDTH, HEIGHT, volts, &mut spans), "seed={SEED:#x}");
    let first_column = ((first_sample as f64 - map.ti) * map.x_per_sample + map.x0).floor() as usize;
    for (column, &(lo, hi)) in (spans.first_column()..).zip(spans.rows()) {
        if column >= first_column && lo <= hi {
            rows[column].0 = rows[column].0.min(lo);
            rows[column].1 = rows[column].1.max(hi);
        }
    }
}

fn fold(rows: &[(i16, i16)]) -> Vec<u16> {
    let mut acc = vec![0; WIDTH * (HEIGHT + 1)];
    for (column, &(lo, hi)) in rows.iter().enumerate() {
        if lo <= hi {
            diff_span(&mut acc, WIDTH, column, lo as usize, hi as usize, 24);
        }
    }
    let mut pixels = vec![0; WIDTH * HEIGHT];
    fold_packed_bands(&mut pixels, &mut acc, WIDTH, HEIGHT, WIDTH, 0..HEIGHT).unwrap();
    assert!(acc.iter().all(|&v| v == 0), "seed={SEED:#x}");
    pixels
}

#[test]
fn lines_fold_is_invariant_at_every_sample_split() {
    let mut seed = SEED;
    let words: Vec<_> = (0..COUNT)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            108 + ((seed >> 16) % 41) as u16
        })
        .collect();
    // Dyadic horizontal projections keep rebased sample coordinates exact.
    // Exercise dense columns, sparse joins, and clipping at both screen edges.
    for (x0, x_per_sample) in [(-2.5, 0.25), (-3.0, 1.0), (1.5, 2.5), (0.0, 0.125)] {
        let map = Projection { ti: 0.5, x_per_sample, x0, y_per_volt: 1.0, y0: 8.0 };
        let mut whole = [EMPTY; WIDTH];
        collect(&words, map, 0, &mut whole);
        let expected = fold(&whole);
        assert!(expected.contains(&24), "seed={SEED:#x}, map={map:?}");
        for split in 0..=words.len() {
            let mut merged = [EMPTY; WIDTH];
            collect(&words[..split], map, 0, &mut merged);
            if split < words.len() {
                collect(&words, map, split, &mut merged);
            }
            assert_eq!(fold(&merged), expected, "seed={SEED:#x}, map={map:?}, split={split}");
        }
    }
}
