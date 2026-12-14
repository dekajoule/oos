// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::columns::{diff_span, fold_packed_bands};

const WIDTH: usize = 7;
const HEIGHT: usize = 8;
const BAND_COLS: usize = 3;

fn index(column: usize, row: usize) -> usize {
    let start = column / BAND_COLS * BAND_COLS;
    let width = BAND_COLS.min(WIDTH - start);
    start * (HEIGHT + 1) + row * width + column - start
}

fn collect(acc: &mut [u16], column: usize, first: usize, last: usize, weight: u16) {
    let start = column / BAND_COLS * BAND_COLS;
    let width = BAND_COLS.min(WIDTH - start);
    let offset = start * (HEIGHT + 1);
    diff_span(&mut acc[offset..offset + width * (HEIGHT + 1)], width, column - start, first, last, weight);
}

#[test]
fn paired_differences_clear_both_edge_bands_at_dirty_boundaries() {
    for dirty in [0..1, 2..6, HEIGHT - 1..HEIGHT, 0..HEIGHT] {
        let mut acc = vec![0u16; WIDTH * (HEIGHT + 1)];
        let mut map: Vec<u16> = (0..WIDTH * HEIGHT).map(|i| (i * 1703) as u16).collect();
        let mut expected = map.clone();
        // Include both columns of the first band and the short final band, with
        // overlapping spans and a sum that wraps in the difference plane.
        for (column, weight) in [(0, 32_767), (0, 32_768), (2, 91), (6, 200), (6, 300)] {
            collect(&mut acc, column, dirty.start, dirty.end - 1, weight);
            for row in dirty.clone() {
                let pixel = &mut expected[row * WIDTH + column];
                *pixel = pixel.saturating_add(weight);
            }
        }
        for column in 0..WIDTH {
            let sum = (0..=HEIGHT).fold(0u16, |sum, row| sum.wrapping_add(acc[index(column, row)]));
            assert_eq!(sum, 0, "unpaired differences in column {column}");
        }
        assert_ne!(acc[index(0, dirty.end)], 0);
        assert_ne!(acc[index(6, dirty.end)], 0);
        fold_packed_bands(&mut map, &mut acc, WIDTH, HEIGHT, BAND_COLS, dirty.clone()).unwrap();
        assert_eq!(map, expected);
        assert!(acc.iter().all(|&value| value == 0));
        fold_packed_bands(&mut map, &mut acc, WIDTH, HEIGHT, BAND_COLS, dirty).unwrap();
        assert_eq!(map, expected);
        assert!(acc.iter().all(|&value| value == 0));
    }
}
