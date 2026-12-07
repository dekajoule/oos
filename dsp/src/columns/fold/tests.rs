// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

#[test]
fn packed_fold_matches_per_record_adds_and_clears_the_closing_row() {
    let (width, height, band_cols) = (7, 9, 3);
    for dirty in [2..5, 0..height] {
        let mut acc = vec![0; width * (height + 1)];
        let mut map: Vec<u16> = (0..width * height).map(|i| (i * 887) as u16).collect();
        let mut expected = map.clone();
        let last = dirty.end - 1;
        for (column, first, last, weight) in [
            (0, dirty.start, last, 32_767),
            (0, dirty.start, last, 32_768),
            (2, last, last, 250),
            (2, last, last, 250),
            (3, dirty.start, last - 1, 200),
            (6, dirty.start, last, 60_000),
            (6, last, last, 5_000),
        ] {
            let band_start = column / band_cols * band_cols;
            let band_width = band_cols.min(width - band_start);
            let offset = band_start * (height + 1);
            diff_span(&mut acc[offset..], band_width, column - band_start, first, last, weight);
            for row in first..=last {
                let pixel = &mut expected[row * width + column];
                *pixel = pixel.saturating_add(weight);
            }
        }

        let last_band_start = 6 * (height + 1);
        assert_eq!(acc[last_band_start + dirty.end], 0u16.wrapping_sub(65_000));
        assert_eq!(fold_packed_bands(&mut map, &mut acc, width, height, band_cols, dirty.clone()), Ok(()));
        assert_eq!(map, expected);
        assert!(acc.iter().all(|&diff| diff == 0));
        assert_eq!(fold_packed_bands(&mut map, &mut acc, width, height, band_cols, dirty), Ok(()));
        assert_eq!(map, expected);
        assert!(acc.iter().all(|&diff| diff == 0));
    }
}

#[test]
fn invalid_geometry_leaves_both_planes_unchanged() {
    let mut map = [13; 6];
    let mut acc = [29; 9];
    for (width, height, band_cols, rows) in
        [(3, 2, 0, 0..2), (2, 2, 2, 0..2), (2, 3, 2, 0..2), (3, usize::MAX, 2, 0..2), (usize::MAX, 2, 2, 0..2)]
    {
        assert_eq!(fold_packed_bands(&mut map, &mut acc, width, height, band_cols, rows), Err(InvalidFoldGeometry),);
        assert_eq!(map, [13; 6]);
        assert_eq!(acc, [29; 9]);
    }
    assert_eq!(fold_packed_bands(&mut map[..5], &mut acc, 3, 2, 2, 0..2), Err(InvalidFoldGeometry));
    assert_eq!(map, [13; 6]);
    assert_eq!(acc, [29; 9]);
}

#[test]
fn clipped_ranges_and_wide_band() {
    let mut map = [13; 6];
    let mut acc = [0; 9];
    let untouched = Range { start: usize::MAX, end: 0 };
    assert_eq!(fold_packed_bands(&mut map, &mut acc, 3, 2, 5, untouched), Ok(()));
    assert_eq!(map, [13; 6]);
    acc[8] = 17;
    assert_eq!(fold_packed_bands(&mut map, &mut acc, 3, 2, 5, Range { start: 9, end: 2 }), Ok(()));
    assert_eq!(acc, [0; 9]);
    assert_eq!(map, [13; 6]);
    diff_span(&mut acc, 3, 2, 0, 1, 7);
    assert_eq!(fold_packed_bands(&mut map, &mut acc, 3, 2, 5, 0..9), Ok(()));
    assert_eq!(map, [13, 13, 20, 13, 13, 20]);
    assert_eq!(acc, [0; 9]);
}

#[test]
fn empty_range_and_zero_width_are_no_ops() {
    let mut map = [13; 2];
    let mut acc = [0; 3];
    assert_eq!(fold_packed_bands(&mut map, &mut acc, 1, 2, usize::MAX, 2..2), Ok(()));
    assert_eq!(map, [13; 2]);
    assert_eq!(acc, [0; 3]);
    assert_eq!(fold_packed_bands(&mut [], &mut [], 0, 2, 1, 0..2), Ok(()));
}
