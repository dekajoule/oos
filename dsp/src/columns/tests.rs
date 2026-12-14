// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

// Scalar oracle for fastdraw::whole::spans. Decode every sample and reduce in volts so the oracle does not
// depend on the extrema property of the code-to-voltage mapping or on the interleaved layout.
fn renderer_rows(samples: &[f32], m: Projection, width: usize, height: usize) -> (usize, Vec<(i16, i16)>) {
    if samples.is_empty() {
        return (0, Vec::new());
    }
    let project = |k: f64| (k - m.ti) * m.x_per_sample + m.x0;
    let c0 = (project(0.0).floor() as i64).max(0);
    let c1 = (project(samples.len() as f64).ceil() as i64).min(width as i64);
    if c1 <= c0 {
        return (0, Vec::new());
    }
    let first = |c: i64| {
        let k = m.ti + (c as f64 - m.x0) / m.x_per_sample;
        (k.ceil().max(0.0) as usize).min(samples.len())
    };
    let rows = (c0..c1)
        .map(|column| {
            let (start, end) = (first(column), first(column + 1));
            if start == end {
                return (i16::MAX, i16::MIN);
            }
            let mut min_volts = f32::INFINITY;
            let mut max_volts = f32::NEG_INFINITY;
            for &sample in &samples[start.saturating_sub(1)..end] {
                min_volts = min_volts.min(sample);
                max_volts = max_volts.max(sample);
            }
            let (a, b) = (min_volts * m.y_per_volt + m.y0, max_volts * m.y_per_volt + m.y0);
            let top = (a.min(b).round() as i32).max(0);
            let bottom = (a.max(b).round() as i32).min(height as i32 - 1);
            if top <= bottom {
                (top as i16, bottom as i16)
            } else {
                (i16::MAX, i16::MIN)
            }
        })
        .collect();
    (c0 as usize, rows)
}

#[test]
fn interleaved_lanes_match_dense_renderer() {
    let (width, height) = (191, 96);
    let mut spans = Spans::default();
    for (gain, y_per_volt, y0) in [
        (1.0 / 7500.0, -19.0, 47.5),
        (1.0 / 7500.0, 12.0, 69.25),
        (-1.0 / 7500.0, 19.0, 49.5),
        (-1.0 / 7500.0, -19.0, 49.5),
        (1e-10, 0.0, 1.5),
        (1.0 / 7500.0, 1.0, -100.0),
        (1.0 / 7500.0, 1.0, 200.0),
    ] {
        let volts = |code: u16| (i32::from(code) - 32768) as f32 * gain - 0.25;
        for len in [0, 1, 2, 15, 16, 17, 1031, 8193] {
            let mut random = 17u32;
            let signal: Vec<u16> = (0..len)
                .map(|i| {
                    random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                    [0, (random >> 16) as u16, u16::MAX][i / 7 % 3]
                })
                .collect();
            let samples: Vec<_> = signal.iter().copied().map(volts).collect();
            for stride in 1..=4 {
                for lane in 0..stride {
                    let mut words = vec![16384; len * stride];
                    for (group, &code) in words.chunks_exact_mut(stride).zip(&signal) {
                        group[lane] = code;
                    }
                    // End the last group immediately after the selected lane.
                    words.truncate(words.len().saturating_sub(stride - lane - 1));
                    let codes = Codes { words: &words, stride, lane };
                    for (x_per_sample, x0) in [(0.23, -2.25), (0.875, 3.125), (1.0, 0.0), (2.625, 42.375)] {
                        let m = Projection { ti: len as f64 * 0.3125, x_per_sample, x0, y_per_volt, y0 };
                        let (first, rows) = renderer_rows(&samples, m, width, height);
                        if rows.is_empty() {
                            seed_output(&mut spans);
                        }
                        assert!(column_spans(codes, m, width, height, volts, &mut spans));
                        assert_eq!(
                            (spans.first_column(), spans.rows()),
                            (first, rows.as_slice()),
                            "len={len}, stride={stride}, lane={lane}, projection={m:?}, gain={gain}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn source_ranges_match_forward_sample_placement() {
    let (width, height) = (7, 12);
    let mut spans = Spans::default();
    let volts = |code| 9.0 - f32::from(code);
    let words = [5, 0, 7, 12, 4, 9, 2, 13, 1, 6, 3];
    for (stride, lane) in [(1, 0), (2, 0), (2, 1), (3, 2), (4, 3)] {
        for words in [&words[..], &words[..lane + 1], &words[..lane]] {
            let codes = Codes { words, stride, lane };
            let samples: Vec<_> = words.iter().skip(lane).step_by(stride).copied().map(volts).collect();
            for (ti, x_per_sample, x0, y0) in [
                (0.25, 0.5, 0.0, 2.0),
                (1.25, 2.0, -0.5, 2.0),
                (0.75, 2.5, 4.25, 2.0),
                (0.25, 0.5, 2.0, -20.0),
                (0.0, 1.0, -20.0, 2.0),
                (0.0, 1.0, 20.0, 2.0),
            ] {
                let m = Projection { ti, x_per_sample, x0, y0, ..MAP };
                let (first, rows) = renderer_rows(&samples, m, width, height);
                assert!(column_spans(codes, m, width, height, volts, &mut spans));
                assert_eq!((spans.first_column(), spans.rows()), (first, rows.as_slice()));

                // These dyadic fixtures let the oracle place individual samples with exact forward arithmetic.
                let sample_x = |sample: usize| (sample as f64 - ti) * x_per_sample + x0;
                let before = |x: usize| (0..samples.len()).filter(|&sample| sample_x(sample) < x as f64).count();
                let expected = (first..first + rows.len()).map(|column| {
                    let samples = before(column)..before(column + 1);
                    let join = (samples.start > 0 && !samples.is_empty()).then(|| samples.start - 1);
                    ColumnSource { samples, join }
                });
                assert_eq!(spans.sources().collect::<Vec<_>>(), expected.collect::<Vec<_>>(), "{codes:?}, {m:?}");
            }
        }
    }
}

const MAP: Projection = Projection { ti: 0.0, x_per_sample: 0.5, x0: 0.0, y_per_volt: 1.0, y0: 0.0 };
const SAMPLES: Codes<'static> = Codes { words: &[2, 12, 4, 5, 6, 8], stride: 1, lane: 0 };

#[test]
fn joins_convert_only_the_preceding_sample_and_the_extrema() {
    let mut spans = Spans::default();
    let converted = std::cell::RefCell::new(Vec::new());
    let codes = Codes { words: &[2, 7, 12, 4, 5, 9], ..SAMPLES };
    let m = Projection { x_per_sample: 0.375, ..MAP };
    assert!(column_spans(
        codes,
        m,
        2,
        20,
        |code| {
            converted.borrow_mut().push(code);
            f32::from(code)
        },
        &mut spans,
    ));
    assert_eq!(spans.rows(), &[(2, 12), (4, 12)]);
    assert_eq!(converted.into_inner(), [2, 12, 4, 9, 12]);

    let separated = Projection { x_per_sample: 2.0, x0: -1.0, ..MAP };
    assert!(column_spans(SAMPLES, separated, 4, 20, f32::from, &mut spans));
    assert_eq!(spans.rows(), &[EMPTY, (2, 12), EMPTY, (4, 12)]);
}

#[test]
fn voltage_rounding_precedes_projection_and_clipping() {
    let mut spans = Spans::default();
    let codes = Codes { words: &[32769], ..SAMPLES };
    let offset = 33_554_432.0;
    let m = Projection { y0: offset, ..MAP };
    let volts = |code: u16| (i32::from(code) - 32768) as f32 - offset;
    assert!(column_spans(codes, m, 1, 4, volts, &mut spans));
    assert_eq!(spans.rows(), &[(0, 0)]);

    let m = Projection { y0: -0.5, ..MAP };
    let codes = Codes { words: &[0, 1, 0, 0], ..SAMPLES };
    assert!(column_spans(codes, m, 2, 4, f32::from, &mut spans));
    assert_eq!(spans.rows(), &[(0, 1), (0, 1)]);
    assert!(column_spans(Codes { words: &[0], ..SAMPLES }, m, 1, 4, f32::from, &mut spans));
    assert_eq!(spans.rows(), &[EMPTY]);

    let codes = Codes { words: &[u16::MAX], ..SAMPLES };
    let m = Projection { y0: -32768.0, ..MAP };
    assert!(column_spans(codes, m, 1, 32768, f32::from, &mut spans));
    assert_eq!(spans.rows(), &[(i16::MAX, i16::MAX)]);
}

fn seed_output(spans: &mut Spans) {
    let visible = Projection { x0: 1.0, ..MAP };
    assert!(column_spans(SAMPLES, visible, 2, 20, f32::from, spans));
    assert_eq!((spans.first_column(), spans.rows()), (1, [(2, 12)].as_slice()));
}

#[test]
fn invalid_inputs_and_empty_records_clear_reused_output() {
    let mut spans = Spans::default();
    let check_empty = |spans: &Spans| {
        assert_eq!((spans.first_column(), spans.rows()), (0, [].as_slice()));
        assert_eq!(spans.sources().len(), 0);
        assert!(spans.sample_edges.is_empty());
    };
    for (codes, width, m) in [
        (Codes { words: &[], ..SAMPLES }, 2, MAP),
        (Codes { words: &[2], stride: 2, lane: 1 }, 2, MAP),
        (SAMPLES, 0, MAP),
        (SAMPLES, 2, Projection { x0: -3.0, ..MAP }),
        (SAMPLES, 2, Projection { x0: 3.0, ..MAP }),
    ] {
        seed_output(&mut spans);
        let capacity = (spans.rows.capacity(), spans.sample_edges.capacity());
        assert!(column_spans(codes, m, width, 20, f32::from, &mut spans));
        check_empty(&spans);
        assert_eq!((spans.rows.capacity(), spans.sample_edges.capacity()), capacity);
    }

    for (codes, height, m) in [
        (Codes { stride: 0, ..SAMPLES }, 20, MAP),
        (Codes { lane: 1, ..SAMPLES }, 20, MAP),
        (SAMPLES, 0, MAP),
        (SAMPLES, 32769, MAP),
        (SAMPLES, 20, Projection { x_per_sample: -1.0, ..MAP }),
        (SAMPLES, 20, Projection { x_per_sample: 0.0, ..MAP }),
        (SAMPLES, 20, Projection { x_per_sample: f64::INFINITY, ..MAP }),
        (SAMPLES, 20, Projection { x0: f64::NAN, ..MAP }),
        (SAMPLES, 20, Projection { ti: f64::NEG_INFINITY, ..MAP }),
        (SAMPLES, 20, Projection { x_per_sample: f64::MAX, ..MAP }),
        (SAMPLES, 20, Projection { y0: f32::NAN, ..MAP }),
        (SAMPLES, 20, Projection { y_per_volt: f32::INFINITY, ..MAP }),
    ] {
        seed_output(&mut spans);
        assert!(!column_spans(codes, m, 2, height, f32::from, &mut spans));
        check_empty(&spans);
    }

    seed_output(&mut spans);
    let oversize = Projection { x_per_sample: usize::MAX as f64, ..MAP };
    assert!(!column_spans(SAMPLES, oversize, usize::MAX, 20, f32::from, &mut spans));
    check_empty(&spans);

    // Reject a bad extremum or a bad join after the first column has already been written.
    for bad_call in [3, 5] {
        seed_output(&mut spans);
        let calls = std::cell::Cell::new(0);
        let volts = |code| {
            calls.set(calls.get() + 1);
            if calls.get() == bad_call {
                f32::NAN
            } else {
                f32::from(code)
            }
        };
        assert!(!column_spans(SAMPLES, MAP, 2, 20, volts, &mut spans));
        check_empty(&spans);
    }
}

// Break it catches (draw-pipeline plan, step 6): a band rounding its sample boundaries on its own (a projection shifted
// by its first column) instead of in global columns, a band losing the join of its first column, or a band's first
// column or rows placed off the whole picture's.
#[test]
fn bands_put_together_give_the_whole_picture() {
    let height = 40;
    let (mut whole, mut part) = (Spans::default(), Spans::default());
    let mut random = 7u32;
    let signal: Vec<u16> = (0..600)
        .map(|i| {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            [16, (random >> 20) as u16, 4000 - i as u16 * 6][i / 5 % 3]
        })
        .collect();
    let volts = |code: u16| (f32::from(code) - 2048.0) / 128.0;
    let mut cases = 0;
    for (stride, lane) in [(1, 0), (2, 1), (4, 2)] {
        let mut words = vec![2048; signal.len() * stride];
        for (group, &code) in words.chunks_exact_mut(stride).zip(&signal) {
            group[lane] = code;
        }
        for len in [0, 1, 2, 7, signal.len()] {
            let codes = Codes { words: &words[..len * stride], stride, lane };
            for (ti, x_per_sample, x0, width) in [
                (0.0, 2.03, -0.03, 3),
                (0.0, 0.1, -0.03, 97),
                (300.3, 0.37, 48.5, 97),
                (17.0, 0.0625, -0.7, 61),
                (0.0, 1.0 / 3.0, 0.1, 243),
                (599.9, 0.49, 970.0, 970),
            ] {
                let m = Projection { ti, x_per_sample, x0, y_per_volt: -3.0, y0: 20.5 };
                assert!(column_spans(codes, m, width, height, volts, &mut whole));
                let (first, end) = (whole.first_column(), whole.first_column() + whole.rows().len());
                let edges: Vec<_> = whole.sources().collect();
                // every cut into two bands, and four bands of about a quarter
                let quarter = width.div_ceil(4);
                let mut cuts: Vec<Vec<usize>> = (0..=width).map(|c| vec![0, c, width]).collect();
                cuts.push((0..4).map(|k| (k * quarter).min(width)).chain([width]).collect());
                for cut in cuts {
                    let (mut rows, mut sources) = (Vec::new(), Vec::new());
                    for band in cut.windows(2).map(|b| b[0]..b[1]) {
                        assert!(band_spans(codes, m, band.clone(), height, volts, &mut part));
                        let reached = band.start.max(first)..band.end.min(end);
                        let context = format!("stride {stride} len {len} {m:?} width {width} band {band:?}");
                        if reached.is_empty() {
                            assert!(part.rows().is_empty(), "{context}");
                            continue;
                        }
                        assert_eq!(part.first_column(), reached.start, "{context}");
                        assert_eq!(part.rows().len(), reached.len(), "{context}");
                        rows.extend_from_slice(part.rows());
                        sources.extend(part.sources());
                    }
                    assert_eq!(rows, whole.rows(), "stride {stride} len {len} {m:?} cut {cut:?}");
                    assert_eq!(sources, edges, "stride {stride} len {len} {m:?} cut {cut:?}");
                    cases += 1;
                }
            }
        }
    }
    assert!(cases > 3000, "{cases} cases");
}

// Break it catches: the shared boundary drifting from the walk of `column_spans` (the band kernels and the Dots take
// their boundaries from it).
#[test]
fn the_column_edge_is_the_walks_boundary() {
    let m = Projection { ti: 0.0, x_per_sample: 2.03, x0: -0.03, ..MAP };
    // ichnograph's case: in global columns the second sample is column 2's (edges 1 and 2 around it); a band from
    // column 1 drawn with the projection shifted by one column puts the edge of its column 1 (global 2) after it
    assert_eq!((0..4).map(|c| m.column_edge(c, 2)).collect::<Vec<_>>(), [1, 1, 1, 2]);
    let shifted = Projection { x0: m.x0 - 1.0, ..m };
    assert_eq!(shifted.column_edge(1, 2), 2);
    assert_eq!(m.reached(2, 0..3), Some(0..3));
    assert_eq!(m.reached(2, 1..2), Some(1..2));
    assert_eq!(Projection { x0: f64::NAN, ..m }.reached(2, 0..3), None);
    // clamped to the record at both ends
    assert_eq!(Projection { ti: 5.0, ..m }.column_edge(0, 2), 2);
    assert_eq!(Projection { x0: 10.0, ..m }.column_edge(0, 2), 0);
}

// Decode the entire lane first, then assign each group forward and rasterize each column independently.
fn decoded_peak_deposit(volts: &[f32], m: Projection, width: usize, step: usize, dots: bool, plane: &mut [u16]) {
    let mut spans = vec![(f32::INFINITY, f32::NEG_INFINITY); width];
    for (group, points) in volts.chunks(step).enumerate() {
        let point = (group * step + step / 2) as f64;
        let column = ((point - m.ti) * m.x_per_sample + m.x0).floor() as isize;
        if let Some((lo, hi)) = spans.get_mut(column as usize) {
            for &point in points {
                *lo = lo.min(point);
                *hi = hi.max(point);
            }
        }
    }
    for (column, (mut lo, mut hi)) in spans.into_iter().enumerate() {
        if lo > hi {
            continue;
        }
        if !dots {
            let edge = m.ti + (column as f64 - m.x0) / m.x_per_sample;
            let index = ((edge - (step / 2) as f64) / step as f64).ceil() as i64 - 1;
            if let Some(join) = usize::try_from(index).ok().and_then(|i| volts.chunks(step).nth(i)) {
                let (a, b) = crate::kernels::min_max(join);
                if b < lo {
                    lo = b;
                } else if a > hi {
                    hi = a;
                }
            }
        }
        let [a, b] = [lo, hi].map(|point| (point * m.y_per_volt + m.y0).round() as i32);
        for (r, row) in plane.chunks_exact_mut(width).enumerate() {
            if (a.min(b)..=a.max(b)).contains(&(r as i32)) {
                row[column] = row[column].saturating_add(24);
            }
        }
    }
}

#[test]
fn native_peak_bands_match_decoded_records_across_batches() {
    let (width, height) = (9, 15);
    let mut rows = Vec::new();
    for (geometry, step) in [(PeakGeometry::Pairs, 2), (PeakGeometry::Alternating, 1)] {
        for (ti, dx, x0) in [(1.0, 0.1, 2.4), (6.25, 0.25, 0.125), (6.5, 1.3, 0.5), (2., 0.5, 0.)] {
            for dots in [false, true] {
                for sign in [-1.0, 1.0] {
                    let volts = |code| (f32::from(code) - 13.0) * sign;
                    let mut expected = vec![65500u16; width * height];
                    let mut records = Vec::new();
                    for (offset, len) in [(1, 0), (1, 1), (2, 8), (3, 13), (4, 17), (1, 21)] {
                        // Lane 1 ends in a partial interleave group. Adjacent extrema occur in either order.
                        let words = (0..len)
                            .flat_map(|i| [u16::MAX, ((i * 13 + (i % 5) * 7 + offset) % 29) as u16, u16::MAX])
                            .take(len * 3 - usize::from(len != 0))
                            .collect::<Vec<_>>();
                        let m = Projection {
                            ti: ti + offset as f64 * 0.5,
                            x_per_sample: dx,
                            x0,
                            y_per_volt: -0.75,
                            y0: 6.5,
                        };
                        let decoded = words.iter().skip(1).step_by(3).copied().map(volts).collect::<Vec<_>>();
                        decoded_peak_deposit(&decoded, m, width, step, dots, &mut expected);
                        records.push((words, m));
                    }
                    for split in 0..=records.len() {
                        let mut actual = vec![65500u16; width * height];
                        for batch in [&records[..split], &records[split..]] {
                            let mut batch_plane = vec![0u16; width * height];
                            for (words, m) in batch {
                                for columns in [0..2, 2..5, 5..width] {
                                    let codes = Codes { words, stride: 3, lane: 1 };
                                    let target = PeakBand { columns, height, dots };
                                    let first = peak_band_spans(codes, *m, target, geometry, volts, &mut rows).unwrap();
                                    for (col, &(lo, hi)) in rows.iter().enumerate() {
                                        for r in lo..=hi {
                                            let cell = &mut batch_plane[r as usize * width + first + col];
                                            *cell = cell.saturating_add(24);
                                        }
                                    }
                                }
                            }
                            for (total, weight) in actual.iter_mut().zip(batch_plane) {
                                *total = total.saturating_add(weight);
                            }
                        }
                        assert_eq!(actual, expected, "{geometry:?} {ti} {dx} {x0} {sign} dots={dots} split={split}");
                    }
                }
            }
        }
    }
}
