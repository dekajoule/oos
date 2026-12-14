// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::columns::{column_spans, diff_span, fold_packed_bands, Codes, Projection, Spans};

const WIDTH: usize = 5;
const HEIGHT: usize = 8;
const BAND: usize = 3;
const WEIGHT: u16 = 24;

fn fold(records: &[&[u16]], cuts: &[usize]) -> Vec<u16> {
    let mut map = vec![0; WIDTH * HEIGHT];
    let mut acc = vec![0; WIDTH * (HEIGHT + 1)];
    let mut spans = Spans::default();
    let projection = Projection { ti: 0.0, x_per_sample: 0.5, x0: 0.0, y_per_volt: 1.0, y0: 0.0 };
    for bounds in cuts.windows(2) {
        for &words in &records[bounds[0]..bounds[1]] {
            assert!(column_spans(
                Codes { words, stride: 1, lane: 0 },
                projection,
                WIDTH,
                HEIGHT,
                f32::from,
                &mut spans
            ));
            for (x, &(first, last)) in (spans.first_column()..).zip(spans.rows()) {
                if first <= last {
                    let start = x / BAND * BAND;
                    let width = BAND.min(WIDTH - start);
                    let offset = start * (HEIGHT + 1);
                    diff_span(
                        &mut acc[offset..offset + width * (HEIGHT + 1)],
                        width,
                        x - start,
                        first as usize,
                        last as usize,
                        WEIGHT,
                    );
                }
            }
        }
        fold_packed_bands(&mut map, &mut acc, WIDTH, HEIGHT, BAND, 0..HEIGHT).unwrap();
        assert!(acc.iter().all(|&x| x == 0));
    }
    map
}

#[test]
fn min_max_records_fold_equally_across_call_boundaries() {
    // Full-scale codes lie outside this projection; code 7 is the last visible row.
    let records: &[&[u16]] = &[
        &[3; 10],
        &[7; 10],
        &[0, u16::MAX, 1, 7, 2, 6, 3, 5, 4, 4],
        &[7, 0, 7, 0, 7, 0, 7, 0, 7, 0],
        &[u16::MAX; 10],
        &[0; 10],
    ];
    for n in 1..=records.len() {
        let expected = fold(&records[..n], &[0, n]);
        assert!(expected.iter().any(|&pixel| pixel != 0));
        for a in 0..=n {
            assert_eq!(fold(&records[..n], &[0, a, n]), expected, "n={n} split={a}");
            for b in a..=n {
                assert_eq!(fold(&records[..n], &[0, a, b, n]), expected, "n={n} splits={a},{b}");
            }
        }
    }
}
