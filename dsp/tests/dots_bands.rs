// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Dots drawn band by band (draw-pipeline plan, step 6): a band's sample boundaries are evaluated in global column
//! coordinates (`Projection::column_edge`) and mapped to band-local storage afterwards. The regression case is
//! ichnograph's: a band drawn with the projection shifted by its first column rounds its boundaries on its own, and a
//! dot on a band boundary moves to the next column.

use oos_dsp::codes::{volt, Scale};
use oos_dsp::columns::{deposit_dots, Codes, Projection};
use std::ops::Range;

const SCALE: Scale = Scale { zero: 16, per_code: 1.0, offset: 0.0 };

/// The Dots of `band` (global columns) into its own `band.len()` x `height` plane: boundaries in global columns, the
/// row of a sample as `deposit_dots` rounds it.
fn band_dots(
    codes: Codes<'_>,
    m: Projection,
    scale: Scale,
    band: Range<usize>,
    height: usize,
    weight: u16,
) -> Vec<u16> {
    let width = band.len();
    let mut plane = vec![0u16; width * height];
    let count = codes.words.len().saturating_sub(codes.lane).div_ceil(codes.stride);
    for c in m.reached(count, band.clone()).expect("finite projection") {
        for k in m.column_edge(c, count)..m.column_edge(c + 1, count) {
            let row = (volt(codes.words[k * codes.stride + codes.lane], scale) * m.y_per_volt + m.y0).round();
            if row >= 0.0 && row < height as f32 {
                let cell = &mut plane[row as usize * width + c - band.start];
                *cell = cell.saturating_add(weight);
            }
        }
    }
    plane
}

/// The band planes of `cut` put side by side into one `width` x `height` plane.
fn compose(planes: &[(Range<usize>, Vec<u16>)], width: usize, height: usize) -> Vec<u16> {
    let mut whole = vec![0; width * height];
    for (band, plane) in planes {
        for row in 0..height {
            whole[row * width + band.start..row * width + band.end]
                .copy_from_slice(&plane[row * band.len()..(row + 1) * band.len()]);
        }
    }
    whole
}

// Break it catches: a band that rounds its boundaries in its own (shifted) columns.
#[test]
fn a_dot_on_a_band_boundary_stays_in_its_global_column() {
    let (width, height) = (3, 3);
    let codes = Codes { words: &[16, 16], stride: 1, lane: 0 };
    let m = Projection { ti: 0.0, x_per_sample: 2.03, x0: -0.03, y_per_volt: 1.0, y0: 1.0 };
    let mut full = vec![0; width * height];
    assert!(deposit_dots(codes, m, SCALE, width, height, 24, &mut full));
    // one dot, row 1 column 2: (2 - (-0.03)) / 2.03 is 1 exactly
    assert_eq!(full, [0, 0, 0, 0, 0, 24, 0, 0, 0]);

    let bands = [0..1, 1..3];
    let planes: Vec<_> = bands.iter().map(|b| (b.clone(), band_dots(codes, m, SCALE, b.clone(), height, 24))).collect();
    assert_eq!(compose(&planes, width, height), full);

    // the shifted projection puts it in column 1: (1 - (-1.03)) / 2.03 is 1.0000000000000002
    let shifted: Vec<_> = bands
        .iter()
        .map(|b| {
            let mut plane = vec![0; b.len() * height];
            let local = Projection { x0: m.x0 - b.start as f64, ..m };
            assert!(deposit_dots(codes, local, SCALE, b.len(), height, 24, &mut plane));
            (b.clone(), plane)
        })
        .collect();
    assert_eq!(compose(&shifted, width, height), [0, 0, 0, 0, 24, 0, 0, 0, 0]);
}

// Break it catches: band composition and the whole plane parting anywhere else (fractional projections, interleaved
// lanes, clipped rows, saturation).
#[test]
fn dots_of_bands_put_together_are_the_whole_planes() {
    let height = 31;
    let mut random = 3u32;
    let signal: Vec<u16> = (0..700)
        .map(|_| {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            (random >> 26) as u16
        })
        .collect();
    let scale = Scale { zero: 32, per_code: 0.37, offset: -0.2 };
    let mut cases = 0;
    for (stride, lane) in [(1, 0), (2, 1), (4, 3)] {
        let mut words = vec![0; signal.len() * stride];
        for (group, &code) in words.chunks_exact_mut(stride).zip(&signal) {
            group[lane] = code;
        }
        let codes = Codes { words: &words, stride, lane };
        for (ti, x_per_sample, x0, width) in
            [(0.0, 2.03, -0.03, 11), (350.3, 0.37, 48.5, 97), (3.0, 0.1, -0.03, 61), (0.0, 1.0 / 3.0, 0.1, 243)]
        {
            let m = Projection { ti, x_per_sample, x0, y_per_volt: -2.0, y0: 15.5 };
            for weight in [24, 60_000] {
                let mut full = vec![0; width * height];
                assert!(deposit_dots(codes, m, scale, width, height, weight, &mut full));
                for split in 0..=width {
                    let quarter = (width / 4).max(1).min(width);
                    for cut in [vec![0, split, width], vec![0, quarter.min(split), split, width]] {
                        let planes: Vec<_> = cut
                            .windows(2)
                            .map(|b| (b[0]..b[1], band_dots(codes, m, scale, b[0]..b[1], height, weight)))
                            .collect();
                        assert!(compose(&planes, width, height) == full, "{m:?} weight {weight} cut {cut:?}");
                        cases += 1;
                    }
                }
            }
        }
    }
    assert!(cases > 1000, "{cases} cases");
}
