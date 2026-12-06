// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Dense column composition with exact horizontal projections. Sparse zoom is not covered.

use oos_dsp::columns::{column_spans, Codes, Projection, Spans};

const HEIGHT: usize = 8;
const MAP: Projection = Projection { ti: 0.0, x_per_sample: 0.0625, x0: 0.0, y_per_volt: 1.0, y0: 0.0 };

fn check_composition(
    codes: Codes<'_>,
    map: Projection,
    width: usize,
    zoom: usize,
    gain: f32,
    expected_rows: &[(i16, i16)],
) -> (Spans, Spans) {
    let context = (codes, map, width, zoom, gain);
    let volts = |code| (f32::from(code) - 16.0) * gain + 3.0;
    let factor = zoom as f64;
    let zoomed_map = Projection { x_per_sample: map.x_per_sample * factor, x0: map.x0 * factor, ..map };
    assert!(zoomed_map.x_per_sample <= 0.5);

    let (mut original, mut zoomed) = (Spans::default(), Spans::default());
    assert!(column_spans(codes, map, width, HEIGHT, volts, &mut original), "{context:?}");
    assert!(column_spans(codes, zoomed_map, width * zoom, HEIGHT, volts, &mut zoomed), "{context:?}");
    assert_eq!(original.rows(), expected_rows, "{context:?}");

    let first = zoomed.first_column();
    let end = first + zoomed.rows().len();
    assert!(first >= original.first_column() * zoom && end <= (original.first_column() + original.rows().len()) * zoom);
    let mut zoomed_sources = zoomed.sources();
    for (offset, (source, &rows)) in original.sources().zip(original.rows()).enumerate() {
        let column = original.first_column() + offset;
        let mut edge = source.samples.start;
        let mut merged = (i16::MAX, i16::MIN);
        let mut first_join = None;
        let mut has_samples = false;

        for subcolumn in column * zoom..(column + 1) * zoom {
            if !(first..end).contains(&subcolumn) {
                continue; // Outside the reached footprint, the column contributes no samples or rows.
            }
            let part = zoomed_sources.next().unwrap();
            assert_eq!(part.samples.start, edge, "{context:?}, column {subcolumn}, {part:?}");
            edge = part.samples.end;
            let (top, bottom) = zoomed.rows()[subcolumn - first];
            if part.samples.is_empty() {
                assert_eq!(part.join, None, "{context:?}, column {subcolumn}");
                assert!(top > bottom, "{context:?}, column {subcolumn}");
            } else {
                // Keep the first join. Each later join repeats a sample already assigned within this coarse column.
                assert_eq!(part.join, part.samples.start.checked_sub(1), "{context:?}, column {subcolumn}");
                if !has_samples {
                    first_join = part.join;
                    has_samples = true;
                }
            }
            if top <= bottom {
                merged = (merged.0.min(top), merged.1.max(bottom));
            }
        }

        assert_eq!(edge, source.samples.end, "{context:?}, column {column}, {source:?}");
        assert_eq!(first_join, source.join, "{context:?}, column {column}");
        assert_eq!(merged, rows, "{context:?}, column {column}, {source:?}");
    }
    assert_eq!(zoomed_sources.count(), 0, "{context:?}");
    (original, zoomed)
}

#[test]
fn clipped_dense_columns_compose_on_every_lane() {
    // At width 2 the view starts at sample 4 and ends before sample 36.
    let map = Projection { ti: 4.0, ..MAP };
    for stride in [1, 2, 4] {
        let words: Vec<_> = (0..40 * stride - 1)
            .map(|index| {
                let (sample, lane) = (index / stride, index % stride);
                match sample {
                    3 => 32 + lane as u16,
                    4..=19 => lane as u16,
                    _ => 16 + lane as u16,
                }
            })
            .collect();
        for lane in 0..stride {
            let codes = Codes { words: &words, stride, lane };
            for zoom in [2, 4, 8] {
                for (gain, second_rows) in [(1.0, (0, 3 + lane as i16)), (-1.0, (3 - lane as i16, 7))] {
                    let (original, zoomed) = check_composition(codes, map, 2, zoom, gain, &[(0, 7), second_rows]);
                    assert_eq!(original.first_column(), 0);
                    assert!(zoomed
                        .sources()
                        .zip(zoomed.rows())
                        .any(|(source, &(top, bottom))| { !source.samples.is_empty() && top > bottom }));
                    assert_eq!(original.sources().map(|source| source.samples).collect::<Vec<_>>(), [4..20, 20..36]);
                }
            }
        }
    }
}

#[test]
fn delayed_dense_columns_compose_through_the_partial_tail() {
    // The final group contains lanes 0 through 2. Lane 3 ends one sample earlier.
    let words = [16; 11];
    let map = Projection { x0: 2.5, x_per_sample: 0.25, ..MAP };
    for lane in 0..4 {
        let codes = Codes { words: &words, stride: 4, lane };
        let expected = if lane == 3 { &[(3, 3)][..] } else { &[(3, 3), (3, 3)][..] };
        let (original, _) = check_composition(codes, map, 4, 2, 1.0, expected);
        assert_eq!(original.first_column(), 2);
        assert_eq!(original.sources().last().unwrap().samples.end, if lane == 3 { 2 } else { 3 });
    }
}

#[test]
fn reached_empty_column_contributes_no_join_or_rows() {
    let codes = Codes { words: &[16], stride: 1, lane: 0 };
    let map = Projection { x0: 0.375, x_per_sample: 0.25, ..MAP };
    let (_, zoomed) = check_composition(codes, map, 1, 2, 1.0, &[(3, 3)]);
    assert_eq!(zoomed.first_column(), 0);
    assert_eq!(zoomed.sources().map(|source| source.samples).collect::<Vec<_>>(), [0..1, 1..1]);
}
