// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::columns::{column_spans, Codes, Projection, Spans};

#[path = "support/column_spans.rs"]
mod column_spans_reference;
use column_spans_reference::{scalar_spans, EMPTY};

#[test]
fn column_ranges_and_rows_match_forward_sample_walk() {
    let mut spans = Spans::default();
    let mut seed = 17u32;
    for len in [0, 1, 2, 7, 31, 64, 257] {
        let random: Vec<_> = (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 16) as u16
            })
            .collect();
        let rising: Vec<_> = (0..len).map(|i| (i * 251) as u16).collect();
        let falling: Vec<_> = rising.iter().rev().copied().collect();
        for signal in [&random, &vec![32768; len], &rising, &falling] {
            for stride in 1..=4 {
                for lane in 0..stride {
                    let mut words = vec![u16::MAX; len * stride];
                    for (group, &code) in words.chunks_exact_mut(stride).zip(signal) {
                        group[lane] = code;
                    }
                    words.truncate(words.len().saturating_sub(stride - lane - 1));
                    let codes = Codes { words: &words, stride, lane };
                    for (ti, x_per_sample, x0) in
                        [(0.0, 0.25, 0.0), (0.0, 1.0, 0.0), (0.5, 2.5, 2.0), (3.25, 4.0, -0.25), (8.0, 0.5, 1.0)]
                    {
                        for gain in [-0.001, 0.001] {
                            let m = Projection { ti, x_per_sample, x0, y_per_volt: gain, y0: 24.5 };
                            let volts = |code| f32::from(code) - 32768.0;
                            let (first, rows, sources) = scalar_spans(codes, m, 64, 48, volts);
                            assert!(column_spans(codes, m, 64, 48, volts, &mut spans));
                            assert_eq!(
                                (spans.first_column(), spans.rows()),
                                (first, rows.as_slice()),
                                "{codes:?}, {m:?}"
                            );
                            assert_eq!(spans.sources().collect::<Vec<_>>(), sources, "{codes:?}, {m:?}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn sparse_columns_keep_empty_ranges_and_join_across_gaps() {
    let codes = Codes { words: &[4, 12], stride: 1, lane: 0 };
    let m = Projection { ti: 0.0, x_per_sample: 3.0, x0: 1.0, y_per_volt: 1.0, y0: 0.0 };
    let mut spans = Spans::default();
    assert!(column_spans(codes, m, 12, 20, f32::from, &mut spans));
    assert_eq!(spans.first_column(), 1);
    assert_eq!(spans.rows(), &[(4, 4), EMPTY, EMPTY, (4, 12), EMPTY, EMPTY]);
    let sources: Vec<_> = spans.sources().map(|s| (s.samples, s.join)).collect();
    assert_eq!(sources, [(0..1, None), (1..1, None), (1..1, None), (1..2, Some(0)), (2..2, None), (2..2, None)]);
}
