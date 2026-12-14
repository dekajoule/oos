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

#[test]
fn every_band_width_matches_full_width_fold() {
    let (width, height) = (11, 8);
    for dirty in [0..1, 2..6, height - 1..height, 0..height] {
        let initial: Vec<u16> = (0..width * height).map(|i| (i * 1703) as u16).collect();
        let mut full = vec![0; width * (height + 1)];
        for column in 0..width {
            // Leave one quiet column and put distinct weights on both sides of
            // every possible band boundary. Overlap at the last dirty row.
            if column == width / 2 {
                continue;
            }
            diff_span(&mut full, width, column, dirty.start, dirty.end - 1, 30_000 + column as u16);
            diff_span(&mut full, width, column, dirty.end - 1, dirty.end - 1, 35_000);
        }
        let mut expected = initial.clone();
        let mut reference_acc = full.clone();
        fold_packed_bands(&mut expected, &mut reference_acc, width, height, width, dirty.clone()).unwrap();
        assert!(reference_acc.iter().all(|&diff| diff == 0));
        assert_ne!(expected, initial);

        for band_cols in 1..=width + 1 {
            let mut acc = vec![0; full.len()];
            // Repack the same differences into views of a single plane,
            // including the closing row and any short final band.
            for start in (0..width).step_by(band_cols) {
                let count = band_cols.min(width - start);
                let offset = start * (height + 1);
                for row in 0..=height {
                    let from = row * width + start;
                    let to = offset + row * count;
                    acc[to..to + count].copy_from_slice(&full[from..from + count]);
                }
            }
            let mut actual = initial.clone();
            fold_packed_bands(&mut actual, &mut acc, width, height, band_cols, dirty.clone()).unwrap();
            assert_eq!(actual, expected, "band width {band_cols}, dirty {dirty:?}");
            assert!(acc.iter().all(|&diff| diff == 0), "band width {band_cols}, dirty {dirty:?}");
        }
    }
}

#[test]
fn record_grant_bounds_both_signed_endpoints() {
    let mut map = [0; 2];
    let mut plane = [0; 3];
    let mut band = RecordBand::new(&mut map, &mut plane, 1, 1).unwrap();
    for _ in 0..MAX_DIFFERENCE_RECORDS {
        assert_eq!(band.deposit(0, &[(0, 1)]), 0);
    }
    assert_eq!(band.differences, &[i16::MAX as u16, 0, (-i16::MAX) as u16]);
    assert_eq!(band.deposit(0, &[(0, 0)]), 1);
    // The full grant is folded before the next record is taken: the map holds
    // the first records and the plane only the new one.
    assert_eq!((&*band.map, &*band.differences, band.pending), (&[32_767, 32_767][..], &[1, u16::MAX, 0][..], 1));
    band.fold();
    assert_eq!(map, [32_768, 32_767]);
    assert_eq!(plane, [0; 3]);
}

/// Dots collected as saturating pixels in packed bands: far more than 65,535 of weight on one pixel, every band
/// width, a dirty map; the same map as the direct saturating adds, and the bands cleared. Differences would wrap here.
#[test]
fn dot_bands_saturate_like_direct_adds_for_every_band_width() {
    let (width, height) = (7, 6);
    let dirty = 1..5;
    let initial: Vec<u16> = (0..width * height).map(|i| (i * 2_311) as u16).collect();
    // (column, first, last, weight, times): 3,000 dots of 24 on one pixel are 72,000, a wrap to 6,464 as differences
    let dots = [(0, 2, 2, 24, 3_000), (3, 1, 4, 1, 7), (3, 2, 2, 60_000, 2), (6, 4, 4, 9, 11), (4, 1, 1, 0, 5)];
    let mut expected = initial.clone();
    for &(column, first, last, weight, times) in &dots {
        for _ in 0..times {
            for row in first..=last {
                let pixel = &mut expected[row * width + column];
                *pixel = pixel.saturating_add(weight);
            }
        }
    }
    assert_eq!(expected[2 * width], u16::MAX);
    for band_cols in 1..=width + 1 {
        let mut acc = vec![0; width * (height + 1)];
        for &(column, first, last, weight, times) in &dots {
            let band_start = column / band_cols * band_cols;
            let band_width = band_cols.min(width - band_start);
            let band = &mut acc[band_start * (height + 1)..][..band_width * (height + 1)];
            for _ in 0..times {
                dot_span(band, band_width, column - band_start, first, last, weight);
            }
        }
        let mut actual = initial.clone();
        assert_eq!(fold_dot_bands(&mut actual, &mut acc, width, height, band_cols, dirty.clone()), Ok(()));
        assert_eq!(actual, expected, "band width {band_cols}");
        assert!(acc.iter().all(|&cell| cell == 0), "band width {band_cols}");
    }
}

/// The dot fold adds only the dirty rows, keeps the geometry checks of the difference fold, and an empty or
/// reversed range adds nothing.
#[test]
fn dot_fold_touches_only_dirty_rows_and_checks_geometry() {
    let (width, height, band_cols) = (3, 4, 2);
    let mut map = vec![10; width * height];
    let mut acc = vec![0; width * (height + 1)];
    // band 0 (columns 0 and 1): row 0 and row 2; band 1 (column 2): row 3
    acc[0] = 5;
    acc[2 * 2 + 1] = 6;
    acc[2 * (height + 1) + 3] = 7;
    for rows in [2..2, Range { start: 3, end: 1 }, Range { start: usize::MAX, end: 0 }] {
        assert_eq!(fold_dot_bands(&mut map, &mut acc, width, height, band_cols, rows), Ok(()));
        assert_eq!(map, vec![10; width * height]);
    }
    assert_eq!(fold_dot_bands(&mut map, &mut acc, width, height, band_cols, 1..9), Ok(()));
    let mut expected = vec![10; width * height];
    expected[2 * width + 1] = 16;
    expected[3 * width + 2] = 17;
    assert_eq!(map, expected);
    // row 0 stays collected: outside the range
    assert_eq!(acc.iter().filter(|&&cell| cell != 0).count(), 1);
    assert_eq!(acc[0], 5);
    let (map_before, acc_before) = (map.clone(), acc.clone());
    for (width, height, band_cols) in [(3, 4, 0), (4, 3, 2), (3, usize::MAX, 2)] {
        assert_eq!(fold_dot_bands(&mut map, &mut acc, width, height, band_cols, 0..4), Err(InvalidFoldGeometry));
        assert_eq!((&map, &acc), (&map_before, &acc_before));
    }
}
