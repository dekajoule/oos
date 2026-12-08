// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The dense Dots picture from native codes (`deposit_dots`) against the column representation
//! (`column_spans`) on fixed records (ADR 0083). The reference builds a picture only from the representation's
//! source ranges and the code-to-row conversion. The picture from native codes must equal it cell for cell,
//! and every dot must lie inside the row span of its column.

use oos_dsp::codes::{volt, Scale};
use oos_dsp::columns::{column_spans, deposit_dots, Codes, Projection, Spans};

const SCALE: Scale = Scale { zero: 2048, per_code: 1.0 / 1024.0, offset: 0.0 };
const FLIPPED: Scale = Scale { per_code: -0.0037, offset: 0.19, ..SCALE };
const MAP: Projection = Projection { ti: 0.0, x_per_sample: 1.0, x0: 0.0, y_per_volt: -8.0, y0: 17.0 };

/// A fixed noisy record: the odd multiplier visits every 12-bit code. Other lanes and the padding after the
/// last lane word hold 0xFFFF, so a read of the wrong lane or past the end shows.
fn interleaved(samples: &[u16], stride: usize, lane: usize) -> Vec<u16> {
    let mut words = vec![u16::MAX; (samples.len() - 1) * stride + lane + 1];
    for (i, &code) in samples.iter().enumerate() {
        words[i * stride + lane] = code;
    }
    words
}

fn noise(n: u32) -> Vec<u16> {
    (0..n).map(|i| ((i * 2053 + 73) & 4095) as u16).collect()
}

/// The Dots picture from the representation: the dots of each column's source range, and the check that each
/// reachable dot is inside the column's row span.
fn picture_from_spans(
    codes: Codes<'_>,
    m: Projection,
    scale: Scale,
    (width, height): (usize, usize),
    weight: u16,
    plane: &mut [u16],
) {
    let mut spans = Spans::default();
    assert!(column_spans(codes, m, width, height, |c| volt(c, scale), &mut spans), "{m:?}");
    assert_eq!(spans.rows().len(), spans.sources().len());
    for (k, (source, &(first, last))) in spans.sources().zip(spans.rows()).enumerate() {
        let column = spans.first_column() + k;
        for i in source.samples {
            let row = (volt(codes.words[i * codes.stride + codes.lane], scale) * m.y_per_volt + m.y0).round();
            if row >= 0.0 && row < height as f32 {
                assert!(
                    (first as f32..=last as f32).contains(&row),
                    "column {column}: dot row {row} outside span {first}..={last} for {m:?}"
                );
                let cell = &mut plane[row as usize * width + column];
                *cell = cell.saturating_add(weight);
            }
        }
    }
}

fn check(codes: Codes<'_>, m: Projection, scale: Scale, size: (usize, usize)) {
    for (weight, dirty) in [(0, true), (24, false), (24, true), (60_000, true)] {
        let mut expected = vec![0u16; size.0 * size.1];
        if dirty {
            for (i, cell) in expected.iter_mut().enumerate() {
                *cell = u16::MAX - (i % 41) as u16;
            }
        }
        let mut actual = expected.clone();
        picture_from_spans(codes, m, scale, size, weight, &mut expected);
        assert!(deposit_dots(codes, m, scale, size.0, size.1, weight, &mut actual));
        assert_eq!(
            actual, expected,
            "stride={} lane={} {scale:?} {m:?} size={size:?} weight={weight} dirty={dirty}",
            codes.stride, codes.lane
        );
    }
}

#[test]
fn dense_pictures_match_the_columns_on_fixed_records() {
    let samples = noise(4096);
    for (stride, lane) in [(1, 0), (3, 1), (4, 3)] {
        let words = interleaved(&samples, stride, lane);
        let codes = Codes { words: &words, stride, lane };
        for scale in [SCALE, FLIPPED] {
            for (size, m) in [
                // one sample a column, and the same record on a wider plane (columns beyond it stay empty)
                ((4096, 35), MAP),
                ((5000, 35), MAP),
                // many samples a column
                ((101, 19), Projection { ti: 700.37, x_per_sample: 0.031, x0: 10.5, ..MAP }),
                // fewer than one sample a column, record starting left and ending right of the plane
                ((128, 24), Projection { ti: 4095.25, x_per_sample: 2.5, x0: 120.5, y_per_volt: 4.0, ..MAP }),
                // all codes on one row at a half-row edge, either side of it
                ((96, 7), Projection { y0: -0.5, y_per_volt: 0.0, ..MAP }),
                ((96, 7), Projection { y0: 6.5, y_per_volt: 0.0, ..MAP }),
                // the record starts right of the plane
                ((10, 7), Projection { x0: 20.0, ..MAP }),
            ] {
                check(codes, m, scale, size);
            }
        }
    }
}

/// Where the dense path starts and stops: x_per_sample at the 0.5 limit of the live compression and around it,
/// 1 and 2 samples a column, samples exactly on column edges, and a trigger between samples.
#[test]
fn density_boundaries_agree() {
    let samples = noise(1500);
    let words = interleaved(&samples, 2, 1);
    let codes = Codes { words: &words, stride: 2, lane: 1 };
    for x_per_sample in [0.25, 0.4999, 0.5, 0.5001, 0.75, 1.0, 1.0001, 2.0, 3.0] {
        for ti in [0.0, 0.5, 100.0, 749.75] {
            for x0 in [0.0, 0.5, 300.0] {
                let m = Projection { ti, x_per_sample, x0, ..MAP };
                check(codes, m, SCALE, (1000, 40));
            }
        }
    }
}

/// Records too short or too clipped to reach every column, and the lengths around one interleave group.
#[test]
fn short_and_clipped_records_agree() {
    for len in 1..=9u32 {
        let samples = noise(len);
        for (stride, lane) in [(1, 0), (4, 0), (4, 3)] {
            let words = interleaved(&samples, stride, lane);
            let codes = Codes { words: &words, stride, lane };
            for m in [MAP, Projection { ti: 0.5, x_per_sample: 3.0, ..MAP }, Projection { x0: -2.0, ..MAP }] {
                check(codes, m, SCALE, (12, 36));
            }
        }
    }
}

/// A partial final interleave group counts when it holds the selected lane, and not when it does not.
#[test]
fn partial_final_group_counts_only_with_its_lane() {
    let words: Vec<u16> = (0..10).map(|i| 2048 + 100 * i).collect();
    for lane in 0..3 {
        // 10 words in groups of 3: lane 0 reaches 4 samples, lanes 1 and 2 reach 3
        let codes = Codes { words: &words, stride: 3, lane };
        let mut spans = Spans::default();
        assert!(column_spans(codes, MAP, 8, 36, |c| volt(c, SCALE), &mut spans));
        let reached: usize = spans.sources().map(|s| s.samples.len()).sum();
        assert_eq!(reached, if lane == 0 { 4 } else { 3 }, "lane {lane}");
        check(codes, MAP, SCALE, (8, 36));
    }
}

/// Input both sides refuse: the representation clears its output, and the picture is left untouched.
#[test]
fn invalid_input_is_refused_by_both() {
    let words = [2048u16; 8];
    let nan = Projection { y0: f32::NAN, ..MAP };
    let flat = Projection { x_per_sample: 0.0, ..MAP };
    for (codes, m) in [
        (Codes { words: &words, stride: 2, lane: 2 }, MAP),
        (Codes { words: &words, stride: 1, lane: 0 }, nan),
        (Codes { words: &words, stride: 1, lane: 0 }, flat),
    ] {
        let mut spans = Spans::default();
        assert!(!column_spans(codes, m, 8, 8, |c| volt(c, SCALE), &mut spans));
        assert!(spans.rows().is_empty());
        let mut plane = vec![7u16; 64];
        assert!(!deposit_dots(codes, m, SCALE, 8, 8, 24, &mut plane));
        assert!(plane.iter().all(|&c| c == 7));
    }
}
