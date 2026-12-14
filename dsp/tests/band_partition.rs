// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Independent band pictures using the portable references. The current API expresses a band by
//! subtracting its first global column from x0 and supplying its local width, without slicing the
//! record (the preceding sample may be needed for a Lines join). This is not generally exact for
//! arbitrary floating-point projections: inverse boundaries must be evaluated in global coordinates.
//! Minimal reproducer for both pictures: width 3, bands [0,1) and [1,3), words [16,16], stride 1,
//! lane 0, ti=0, x0=-0.03, x_per_sample=2.03. Full draws at column 2; shifted draws at column 1.
//! The global inverse boundary at 2 is 1.0, but the shifted boundary at 1 is 1.0000000000000002.
//! Their ceilings differ. The composition cases below use exactly representable origin shifts; no
//! pixel tolerance is used. A band API must retain the original projection and global column range.

use oos_dsp::codes::{volt, Scale};
use oos_dsp::columns::{column_spans, deposit_dots, diff_span, fold_packed_bands, Codes, Projection, Spans};

const HEIGHT: usize = 9;
const SCALE: Scale = Scale { zero: 16, per_code: 1.0, offset: 0.0 };
const MAP: Projection = Projection { ti: 0.25, x_per_sample: 1.5, x0: 0.5, y_per_volt: 1.0, y0: 4.0 };

fn pictures(codes: Codes<'_>, map: Projection, width: usize) -> [Vec<u16>; 2] {
    let mut spans = Spans::default();
    assert!(column_spans(codes, map, width, HEIGHT, |code| volt(code, SCALE), &mut spans));
    let mut differences = vec![0; width * (HEIGHT + 1)];
    for (column, &(first, last)) in (spans.first_column()..).zip(spans.rows()) {
        if first <= last {
            diff_span(&mut differences, width, column, first as usize, last as usize, 3);
        }
    }
    let mut lines = vec![0; width * HEIGHT];
    fold_packed_bands(&mut lines, &mut differences, width, HEIGHT, width, 0..HEIGHT).unwrap();
    let mut dots = vec![0; width * HEIGHT];
    assert!(deposit_dots(codes, map, SCALE, width, HEIGHT, 3, &mut dots));
    [lines, dots]
}

fn partition(codes: Codes<'_>, map: Projection, width: usize, count: usize) -> [Vec<u16>; 2] {
    let mut joined = [vec![0; width * HEIGHT], vec![0; width * HEIGHT]];
    for band in 0..count {
        let start = band * width / count;
        let end = (band + 1) * width / count;
        let local_width = end - start;
        let local_map = Projection { x0: map.x0 - start as f64, ..map };
        for (target, part) in joined.iter_mut().zip(pictures(codes, local_map, local_width)) {
            for (row, source) in target.chunks_exact_mut(width).zip(part.chunks_exact(local_width)) {
                row[start..end].copy_from_slice(source);
            }
        }
    }
    joined
}

#[test]
fn independent_bands_reassemble_exact_pictures() {
    for stride in [1, 2, 4] {
        let words: Vec<_> = (0..27 * stride - 1).map(|i| 12 + ((i / stride * 5 + i % stride * 3) % 9) as u16).collect();
        for lane in 0..stride {
            let codes = Codes { words: &words, stride, lane };
            for map in [
                Projection { x_per_sample: 0.25, x0: -0.5, ..MAP },
                Projection { x_per_sample: 1.5, x0: -1.25, ..MAP },
                Projection { x_per_sample: 3.0, x0: 1.5, ..MAP },
                Projection { ti: 12.75, x_per_sample: 2.5, ..MAP },
            ] {
                for width in [5, 7, 11, 17] {
                    let full = pictures(codes, map, width);
                    for count in 1..=4 {
                        let joined = partition(codes, map, width, count);
                        let context = (stride, lane, map, width, count);
                        assert_eq!(joined[0], full[0], "Lines: {context:?}");
                        assert_eq!(joined[1], full[1], "Dots: {context:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn join_crosses_empty_columns_and_band_edge() {
    // Lane 1 has samples at x=0.5 and x=3.5, with two empty columns between them.
    // Two bands of width 7 split at column 3, so the new band needs the earlier sample.
    let codes = Codes { words: &[99, 12, 99, 20, 99], stride: 2, lane: 1 };
    let map = Projection { ti: 0.25, x_per_sample: 3.0, x0: 1.25, ..MAP };
    let full = pictures(codes, map, 7);
    for row in 0..HEIGHT {
        assert_eq!(full[0][row * 7 + 3], 3, "join row {row}");
        assert_eq!(full[1][row * 7 + 3], if row == 8 { 3 } else { 0 });
        for column in [1, 2] {
            assert_eq!(full[0][row * 7 + column], 0);
            assert_eq!(full[1][row * 7 + column], 0);
        }
    }
    assert_eq!(partition(codes, map, 7, 2), full);
}
