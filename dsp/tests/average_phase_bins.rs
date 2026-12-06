// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Arithmetic averaging of synthetic native codes. Exponential Average weighting and its order semantics are outside
//! this model.

const BINS: usize = 16;
const TICKS_PER_SAMPLE: usize = 128;
const TICKS_PER_BIN: usize = TICKS_PER_SAMPLE / BINS;
const HALF_BIN: usize = TICKS_PER_BIN / 2;
// Dyadic phases and i32 sums are exact in f64. The reference sums at most 65,536 dyadic resamples exactly
// (numerators fit in 39 bits). This margin allows rounding in the bin weighting, reduction and final division.
const ROUNDING_CODES: f64 = 1e-9;

#[derive(Clone, Copy)]
struct Record {
    codes: [i16; 3],
    phase: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Bin {
    sums: [i32; 2],
    count: usize,
}

fn fold(records: &[Record]) -> [Bin; BINS] {
    let mut bins = [Bin::default(); BINS];
    for record in records {
        let rounded = (record.phase + HALF_BIN) / TICKS_PER_BIN;
        let sample = rounded / BINS;
        let bin = &mut bins[rounded % BINS];
        bin.count += 1;
        for (sum, &code) in bin.sums.iter_mut().zip(&record.codes[sample..]) {
            *sum += i32::from(code);
        }
    }
    bins
}

fn binned_mean(bins: &[Bin; BINS]) -> Option<f64> {
    let count: usize = bins.iter().map(|bin| bin.count).sum();
    (count != 0).then(|| {
        let sum: f64 = bins
            .iter()
            .enumerate()
            .filter(|(_, bin)| bin.count != 0)
            .map(|(index, bin)| {
                let fraction = index as f64 / BINS as f64;
                (1.0 - fraction) * f64::from(bin.sums[0]) + fraction * f64::from(bin.sums[1])
            })
            .sum();
        sum / count as f64
    })
}

fn reference_mean(records: &[Record]) -> f64 {
    let sum: f64 = records
        .iter()
        .map(|record| {
            let [left, right, _] = record.codes.map(f64::from);
            left + (right - left) * (record.phase as f64 / TICKS_PER_SAMPLE as f64)
        })
        .sum();
    sum / records.len() as f64
}

fn assert_bound(records: &[Record]) -> f64 {
    let max_step = records
        .iter()
        .flat_map(|record| record.codes.windows(2))
        .map(|pair| (i32::from(pair[1]) - i32::from(pair[0])).abs())
        .max()
        .unwrap();
    // Linear resampling commutes with summation at each bin's phase. Each record's piecewise-linear signal
    // has slope bounded by max_step codes/sample, including across wrap into the next sample. Nearest-bin
    // rounding moves the position by at most half a bin (1/32 sample), so the arithmetic mean obeys the same bound.
    let bound = f64::from(max_step) / (2 * BINS) as f64;
    let error = (binned_mean(&fold(records)).unwrap() - reference_mean(records)).abs();
    assert!(error <= bound + ROUNDING_CODES, "error {error} codes, bound {bound} codes");
    error
}

#[test]
fn full_scale_steps_reach_the_half_bin_bound() {
    let codes = [i16::MIN, i16::MAX, i16::MIN];
    let full_step = f64::from(i16::MAX) - f64::from(i16::MIN);
    for phase in 0..TICKS_PER_SAMPLE {
        let error = assert_bound(&[Record { codes, phase }]);
        let from_center = phase % TICKS_PER_BIN;
        let distance = from_center.min(TICKS_PER_BIN - from_center);
        let expected = full_step * distance as f64 / TICKS_PER_SAMPLE as f64;
        assert!((error - expected).abs() <= ROUNDING_CODES, "phase {phase}, error {error}, expected {expected}");
    }
}

#[test]
fn wrapped_phase_adds_the_neighbouring_samples_to_bin_zero() {
    let codes = [17, -1234, 2345];
    let record = Record { codes, phase: TICKS_PER_SAMPLE - HALF_BIN };
    let bins = fold(&[record]);
    assert_eq!(bins[0], Bin { sums: [-1234, 2345], count: 1 });
    assert!(bins[1..].iter().all(|bin| *bin == Bin::default()));
    assert_eq!(binned_mean(&bins), Some(-1234.0));
    assert_bound(&[record]);
    assert_eq!(binned_mean(&fold(&[])), None);
}

#[test]
fn unequal_bin_populations_are_weighted_by_record_count_in_any_order() {
    let mut records = [
        Record { codes: [-200, 400, 900], phase: 0 },
        Record { codes: [120, -40, 390], phase: 8 },
        Record { codes: [91, 222, -6], phase: 123 },
        Record { codes: [-90, 177, 14], phase: 124 },
        Record { codes: [100, 220, 91], phase: 127 },
    ];
    let bins = fold(&records);
    assert_eq!(bins[0], Bin { sums: [197, 505], count: 3 });
    let expected_sum = 197.0 + (120.0 * 15.0 - 40.0) / 16.0 + (91.0 + 222.0 * 15.0) / 16.0;
    assert!((binned_mean(&bins).unwrap() - expected_sum / 5.0).abs() <= ROUNDING_CODES);
    assert_bound(&records);
    records.reverse();
    assert_eq!(fold(&records), bins);
    records.rotate_left(2);
    assert_eq!(fold(&records), bins);
}

#[test]
fn one_bin_can_hold_the_maximum_number_of_full_range_records() {
    // The negative rail limits the common count for both i16 rails in an i32 accumulator.
    let count = (i64::from(i32::MIN) / i64::from(i16::MIN)) as usize;
    assert!(i64::from(i16::MIN) * (count as i64 + 1) < i64::from(i32::MIN));
    let records = vec![Record { codes: [i16::MIN, i16::MAX, 0], phase: TICKS_PER_BIN }; count];
    let bins = fold(&records);
    assert_eq!(bins[1], Bin { sums: [i32::MIN, i32::from(i16::MAX) * count as i32], count });
    assert!(assert_bound(&records) <= ROUNDING_CODES);
}
