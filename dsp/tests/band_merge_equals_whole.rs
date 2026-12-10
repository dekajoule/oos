// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Splitting a picture into bands of 243 columns, folding each band plane on its own and merging the bands into the
//! picture gives the same map as one fold of the whole picture.

use oos_dsp::columns::{diff_span, fold_packed_bands};
use std::ops::Range;

const BAND_COLS: usize = 243;
const HEIGHT: usize = 37;
const MAX_WEIGHT: u16 = 200;

/// Deterministic xorshift, so a failure repeats with the same seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// One record: an inclusive row span and weight per column of `columns`.
struct Record {
    columns: Range<usize>,
    spans: Vec<(usize, usize, u16)>,
}

fn record(rng: &mut Rng, columns: Range<usize>) -> Record {
    let spans = columns
        .clone()
        .map(|_| {
            let (a, b) = (rng.below(HEIGHT), rng.below(HEIGHT));
            (a.min(b), a.max(b), 1 + rng.below(usize::from(MAX_WEIGHT)) as u16)
        })
        .collect();
    Record { columns, spans }
}

fn dirty_rows(records: &[Record]) -> Range<usize> {
    let spans = records.iter().flat_map(|r| r.spans.iter());
    let start = spans.clone().map(|s| s.0).min().unwrap_or(HEIGHT);
    let end = spans.map(|s| s.1 + 1).max().unwrap_or(0);
    start..end
}

/// The whole picture as one band: a row-major plane of `width * (HEIGHT + 1)` differences.
fn fold_whole(initial: &[u16], width: usize, records: &[Record]) -> Vec<u16> {
    let mut map = initial.to_vec();
    let mut plane = vec![0; width * (HEIGHT + 1)];
    for r in records {
        for (column, &(first, last, weight)) in r.columns.clone().zip(&r.spans) {
            diff_span(&mut plane, width, column, first, last, weight);
        }
    }
    fold_packed_bands(&mut map, &mut plane, width, HEIGHT, width, dirty_rows(records)).unwrap();
    assert!(plane.iter().all(|&d| d == 0), "whole plane not cleared");
    map
}

/// Each band of `BAND_COLS` columns has its own plane and map, folded on its own; the band maps are then merged.
/// Returns the merged map and, per column, the band plane it came from.
fn fold_bands_and_merge(initial: &[u16], width: usize, records: &[Record]) -> (Vec<u16>, Vec<usize>) {
    let mut merged = vec![0; width * HEIGHT];
    let mut plane_of = vec![0; width];
    for (band, start) in (0..width).step_by(BAND_COLS).enumerate() {
        let band_width = BAND_COLS.min(width - start);
        let columns = start..start + band_width;
        let mut map: Vec<u16> = (0..HEIGHT)
            .flat_map(|row| &initial[row * width + start..row * width + start + band_width])
            .copied()
            .collect();
        let mut plane = vec![0; band_width * (HEIGHT + 1)];
        let mut band_records = Vec::new();
        for r in records {
            let lo = r.columns.start.max(columns.start);
            let hi = r.columns.end.min(columns.end);
            if lo >= hi {
                continue;
            }
            let spans = r.spans[lo - r.columns.start..hi - r.columns.start].to_vec();
            for (column, &(first, last, weight)) in (lo..hi).zip(&spans) {
                diff_span(&mut plane, band_width, column - start, first, last, weight);
            }
            band_records.push(Record { columns: lo..hi, spans });
        }
        let rows = dirty_rows(&band_records);
        fold_packed_bands(&mut map, &mut plane, band_width, HEIGHT, band_width, rows).unwrap();
        assert!(plane.iter().all(|&d| d == 0), "band plane {band} not cleared");
        for row in 0..HEIGHT {
            merged[row * width + start..row * width + start + band_width]
                .copy_from_slice(&map[row * band_width..(row + 1) * band_width]);
        }
        plane_of[columns].fill(band);
    }
    (merged, plane_of)
}

/// Per pixel, without differences: the weights of every span over it, added with saturation to the initial value.
/// Independent of `fold_packed_bands`, so a fault in its arithmetic cannot hide on both sides.
fn fold_reference(initial: &[u16], width: usize, records: &[Record]) -> Vec<u16> {
    let mut sums = vec![0u16; width * HEIGHT];
    for r in records {
        for (column, &(first, last, weight)) in r.columns.clone().zip(&r.spans) {
            for row in first..=last {
                sums[row * width + column] += weight;
            }
        }
    }
    initial.iter().zip(&sums).map(|(&pixel, &sum)| pixel.saturating_add(sum)).collect()
}

/// The packed layout the renderer keeps: all band planes in one buffer, folded in one call.
fn fold_packed(initial: &[u16], width: usize, records: &[Record]) -> Vec<u16> {
    let mut map = initial.to_vec();
    let mut acc = vec![0; width * (HEIGHT + 1)];
    for r in records {
        for (column, &(first, last, weight)) in r.columns.clone().zip(&r.spans) {
            let start = column / BAND_COLS * BAND_COLS;
            let band_width = BAND_COLS.min(width - start);
            let offset = start * (HEIGHT + 1);
            let band = &mut acc[offset..offset + band_width * (HEIGHT + 1)];
            diff_span(band, band_width, column - start, first, last, weight);
        }
    }
    fold_packed_bands(&mut map, &mut acc, width, HEIGHT, BAND_COLS, dirty_rows(records)).unwrap();
    assert!(acc.iter().all(|&d| d == 0), "packed planes not cleared");
    map
}

fn assert_same(label: &str, width: usize, whole: &[u16], merged: &[u16], plane_of: &[usize]) {
    let first = (0..width).flat_map(|c| (0..HEIGHT).map(move |r| (c, r))).find(|&(c, r)| {
        let i = r * width + c;
        whole[i] != merged[i]
    });
    if let Some((column, row)) = first {
        let i = row * width + column;
        panic!(
            "{label}: first differing column {column} (band plane {}, row {row}): whole {} merged {}",
            plane_of[column], whole[i], merged[i]
        );
    }
}

fn check(seed: u64, width: usize, record_columns: &[Range<usize>]) {
    let mut rng = Rng(seed);
    let initial: Vec<u16> =
        (0..width * HEIGHT).map(|_| if rng.below(4) == 0 { u16::MAX - rng.below(300) as u16 } else { 0 }).collect();
    let records: Vec<Record> = record_columns.iter().map(|c| record(&mut rng, c.clone())).collect();
    let whole = fold_whole(&initial, width, &records);
    let reference = fold_reference(&initial, width, &records);
    let plane_of: Vec<usize> = (0..width).map(|c| c / BAND_COLS).collect();
    assert_same(&format!("seed {seed:#x}, per-pixel reference"), width, &reference, &whole, &plane_of);
    let (merged, merged_plane_of) = fold_bands_and_merge(&initial, width, &records);
    assert_eq!(merged_plane_of, plane_of, "seed {seed:#x}: band plane of each column");
    assert_same(&format!("seed {seed:#x}, separate bands"), width, &whole, &merged, &plane_of);
    let packed = fold_packed(&initial, width, &records);
    assert_same(&format!("seed {seed:#x}, packed bands"), width, &whole, &packed, &plane_of);
}

#[test]
fn random_planes_merge_to_the_whole_fold() {
    for seed in 1..=40u64 {
        let width = [800, 729, 486, 100][seed as usize % 4];
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let columns: Vec<Range<usize>> = (0..1 + rng.below(8))
            .map(|_| {
                let (a, b) = (rng.below(width), rng.below(width));
                a.min(b)..a.max(b) + 1
            })
            .collect();
        check(seed, width, &columns);
    }
}

#[test]
fn a_record_over_part_of_the_screen() {
    check(0x51, 800, std::slice::from_ref(&(300..520)));
    check(0x52, 800, &[10..20, 240..250]);
}

#[test]
fn a_band_edge_on_the_last_column() {
    // 730 = 3 * 243 + 1: the last band is the last column alone.
    check(0x61, 730, std::slice::from_ref(&(0..730)));
    check(0x62, 730, std::slice::from_ref(&(729..730)));
    check(0x63, 730, &[700..730, 0..1]);
}

#[test]
fn the_failure_names_the_first_differing_column_and_plane() {
    let width = 730;
    let whole = vec![0; width * HEIGHT];
    let mut merged = whole.clone();
    merged[5 * width + 729] = 1;
    merged[9 * width + 600] = 1;
    let plane_of: Vec<usize> = (0..width).map(|c| c / BAND_COLS).collect();
    let message = std::panic::catch_unwind(|| assert_same("probe", width, &whole, &merged, &plane_of))
        .expect_err("a difference must fail")
        .downcast::<String>()
        .unwrap();
    assert_eq!(*message, "probe: first differing column 600 (band plane 2, row 9): whole 0 merged 1");
}
