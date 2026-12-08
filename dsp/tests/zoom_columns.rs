// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Dense column composition and sparse source geometry with fractional horizontal projections.
//! Interpolated sparse drawing is not covered.

use oos_dsp::columns::{column_spans, Codes, ColumnSource, Projection, Spans};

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

/// Walk sample positions forward, independently of the inverse column boundaries and code extrema.
fn check_sample_reference(codes: Codes<'_>, map: Projection, width: usize, gain: f32) -> Spans {
    let context = (codes, map, width, gain);
    let samples: Vec<_> = codes.words.chunks(codes.stride).filter_map(|group| group.get(codes.lane)).collect();
    let x = |i: usize| (i as f64 - map.ti) * map.x_per_sample + map.x0;
    let volts = |code| (f32::from(code) - 16.0) * gain + 3.0;
    let row = |i: usize| (volts(*samples[i]) * map.y_per_volt + map.y0).round() as i32;
    let first = x(0).floor().max(0.0) as usize;
    // The footprint extends one sample interval past the last sample, even in sparse views.
    let end = (x(samples.len()).ceil() as usize).min(width);
    let mut actual = Spans::default();
    assert!(column_spans(codes, map, width, HEIGHT, volts, &mut actual), "{context:?}");
    assert_eq!(actual.first_column(), first, "{context:?}");
    assert_eq!(actual.rows().len(), end - first, "{context:?}");
    assert_eq!(actual.sources().len(), end - first, "{context:?}");

    let mut cursor = 0;
    while cursor < samples.len() && x(cursor) < first as f64 {
        cursor += 1;
    }
    for (column, (source, &rows)) in (first..end).zip(actual.sources().zip(actual.rows())) {
        let start = cursor;
        while cursor < samples.len() && x(cursor) < (column + 1) as f64 {
            cursor += 1;
        }
        let join = if start < cursor { start.checked_sub(1) } else { None };
        assert_eq!(source, ColumnSource { samples: start..cursor, join }, "{context:?}, column {column}");
        let (mut top, mut bottom) = (i32::MAX, i32::MIN);
        for i in join.into_iter().chain(start..cursor) {
            top = top.min(row(i));
            bottom = bottom.max(row(i));
        }
        top = top.max(0);
        bottom = bottom.min(HEIGHT as i32 - 1);
        let expected = if top <= bottom { (top as i16, bottom as i16) } else { (i16::MAX, i16::MIN) };
        assert_eq!(rows, expected, "{context:?}, column {column}");
    }
    actual
}

#[test]
fn fractional_zoom_matches_samples_at_both_clipped_edges() {
    for stride in [1, 2, 4] {
        let words: Vec<u16> =
            (0..24 * stride - 1).map(|i| [0, 32, 16, 17, 18, 2, 4, 30][(i / stride + i % stride) % 8]).collect();
        for lane in 0..stride {
            let codes = Codes { words: &words, stride, lane };
            for x_per_sample in [0.5, 0.625, 0.75, 1.0, 1.25, 2.5] {
                let map = Projection { ti: 5.25, x0: 0.375, x_per_sample, ..MAP };
                for gain in [-1.0, 1.0] {
                    let spans = check_sample_reference(codes, map, 8, gain);
                    assert_eq!(spans.first_column(), 0);
                    let first = spans.sources().find(|source| !source.samples.is_empty()).unwrap();
                    assert!(first.samples.start > 0 && first.join.is_some());
                    assert!(
                        spans.sources().last().unwrap().samples.end < words.len().saturating_sub(lane).div_ceil(stride)
                    );
                    if x_per_sample > 1.0 {
                        assert!(spans.sources().any(|source| source.samples.is_empty()));
                    }
                }
            }
        }
    }
}

#[test]
fn sparse_zoom_matches_samples_through_partial_tail_and_empty_columns() {
    let words = [16, 17, 32, 0, 18, 19, 2, 4, 30, 16, 17];
    for lane in 0..4 {
        let codes = Codes { words: &words, stride: 4, lane };
        let map = Projection { ti: 0.25, x0: 2.75, x_per_sample: 2.5, ..MAP };
        for gain in [-1.0, 1.0] {
            let spans = check_sample_reference(codes, map, 12, gain);
            assert_eq!(spans.first_column(), 2);
            let last = spans.sources().last().unwrap();
            assert_eq!(last.samples.end, if lane == 3 { 2 } else { 3 });
            assert!(last.samples.is_empty());
            assert!(spans.sources().any(|source| source.samples.is_empty()));
        }
    }
}
