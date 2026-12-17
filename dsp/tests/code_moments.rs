// SPDX-License-Identifier: GPL-2.0-or-later

//! `oos_dsp::moments` against plain integer sums over the codes and against the float route over volts.

use oos_dsp::codes::{volt, Lane, Scale};
use oos_dsp::kernels::min_max;
use oos_dsp::moments::{Moments, Values};

const LANE: Lane = Lane { stride: 1, word: 0 };

fn bytes(codes: &[u16]) -> Vec<u8> {
    codes.iter().flat_map(|c| c.to_le_bytes()).collect()
}

fn moments(codes: &[u16]) -> Moments {
    Moments::of(&bytes(codes), LANE, 0..codes.len())
}

/// The definition: one sample at a time in wide integers.
fn exact(codes: impl Iterator<Item = u16>) -> Moments {
    codes.fold(Moments::EMPTY, |m, c| Moments {
        count: m.count + 1,
        min: m.min.min(c),
        max: m.max.max(c),
        sum: m.sum + u64::from(c),
        squares: m.squares + u128::from(c).pow(2),
    })
}

fn noise(n: usize) -> Vec<u16> {
    let mut state = 0x9e37_79b9u32;
    (0..n)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 16) as u16
        })
        .collect()
}

// The float route, as the frame statistics take a window: `volt` of each sample, extremes, sums split over eight
// lanes and reduced in lane order, the standard deviation from those sums while avg^2 <= 256 var and from a second
// pass around the mean otherwise.
fn reference(codes: &[u16], s: Scale) -> Values {
    let volts: Vec<_> = codes.iter().map(|&x| volt(x, s)).collect();
    let (min, max) = min_max(&volts);
    let (mut sum, mut squares) = ([0.0; 8], [0.0; 8]);
    for (i, &v) in volts.iter().enumerate() {
        let v = f64::from(v);
        sum[i % 8] += v;
        squares[i % 8] += v * v;
    }
    let n = volts.len() as f64;
    let mean = sum.iter().sum::<f64>() / n;
    let ms = squares.iter().sum::<f64>() / n;
    let var = ms - mean * mean;
    let std = if var > 0.0 && mean * mean <= 256.0 * var {
        var.sqrt()
    } else {
        let mut d = [0.0; 8];
        for (i, &v) in volts.iter().enumerate() {
            d[i % 8] += (f64::from(v) - mean).powi(2);
        }
        (d.iter().sum::<f64>() / n).sqrt()
    };
    Values { min, max, mean, rms: ms.sqrt(), std }
}

/// Checks the values of `m`, the moments of `codes`, against the float route: equal extremes, and mean, RMS and
/// standard deviation within the bound the module documents.
fn check(codes: &[u16], s: Scale, m: Moments) {
    let want = reference(codes, s);
    let got = m.values(s).unwrap();
    assert_eq!((got.min, got.max), (want.min, want.max));
    let far = m.min.abs_diff(s.zero).max(m.max.abs_diff(s.zero));
    let a = f64::from(far) * f64::from(s.per_code).abs();
    let b = a + f64::from(s.offset).abs();
    let u = f64::from(f32::EPSILON) / 2.0;
    let e = u * (a + b + u * a);
    let sums = b * f64::EPSILON * (codes.len().div_ceil(8) + 26) as f64;
    for (name, got, want, bound) in [
        ("mean", got.mean, want.mean, e + 2.0 * sums),
        ("RMS", got.rms, want.rms, e + 2.0 * sums),
        ("std", got.std, want.std, e + 64.0 * sums),
    ] {
        assert!((got - want).abs() <= bound, "{name} {got} vs {want}, bound {bound}, {s:?}");
    }
}

#[test]
fn every_lane_and_window_gives_the_integer_sums() {
    // every stride, word, short last group and odd byte
    let mut record = bytes(&noise(43));
    record.push(0xff);
    for len in [0, 1, 2, 7, 8, record.len() - 2, record.len() - 1, record.len()] {
        let record = &record[..len];
        for stride in 1..=4 {
            for word in 0..stride {
                let lane = Lane { stride, word };
                let n = lane.len(record);
                for a in 0..=n {
                    for b in a..=n {
                        let want = exact((a..b).map(|i| lane.code(record, i)));
                        assert_eq!(Moments::of(record, lane, a..b), want, "{lane:?}, {len} bytes, {a}..{b}");
                    }
                }
            }
        }
    }
}

#[test]
fn long_windows_of_full_scale_codes_do_not_overflow() {
    // longer than a block of narrow sums, with a short last group
    let n = 3 * 65536 + 5;
    let record = vec![0xff; 2 * (4 * (n - 1) + 1)];
    let lane = Lane { stride: 4, word: 0 };
    assert_eq!(lane.len(&record), n);
    let want = exact(std::iter::repeat_n(u16::MAX, n));
    assert_eq!(Moments::of(&record, lane, 0..n), want);
    assert_eq!(Moments::of(&record, Lane { stride: 1, word: 0 }, 0..n), want);
}

#[test]
fn merged_windows_stay_exact_past_u64_squares() {
    // more full-scale samples than u64 squares hold (u64::MAX / 65535^2), by doubling one window
    let mut m = moments(&[u16::MAX; 1 << 10]);
    for _ in 0..27 {
        m = m.merge(&m);
    }
    assert_eq!(m.count, 1 << 37);
    assert_eq!(m.sum, u64::from(u16::MAX) << 37);
    assert_eq!(m.squares, u128::from(u16::MAX).pow(2) << 37);
    let s = Scale { zero: 0, per_code: 1.0, offset: 0.0 };
    let v = m.values(s).unwrap();
    assert_eq!((v.mean, v.rms, v.std), (65535.0, 65535.0, 0.0));
}

#[test]
fn split_moments_match_one_pass() {
    // Uneven length and both code limits exercise the sums independently.
    let mixed = [0, u16::MAX, 32767, 32768, 32769, 11, 1, 65534, 385, 52001, 32770];
    for record in [&mixed[..], &[u16::MAX; 11], &[]] {
        let whole = moments(record);
        for first in 0..=record.len() {
            let a = moments(&record[..first]);
            assert_eq!(a.merge(&moments(&record[first..])), whole, "split at {first}");
            for second in first..=record.len() {
                let b = moments(&record[first..second]);
                let c = moments(&record[second..]);
                assert_eq!(a.merge(&b).merge(&c), whole, "splits at {first}, {second}");
                assert_eq!(a.merge(&b.merge(&c)), whole, "splits at {first}, {second}");
            }
        }
    }
}

#[test]
fn integer_statistics_bound_the_volts_route() {
    let noise = noise(4099);
    // little spread around a code far from `zero`, both sides of the two-pass switch
    let narrow: Vec<_> = (0..1001).map(|i| 65000 + (i % 3) as u16).collect();
    let records: [&[u16]; 6] =
        [&[32768; 9], &[32767, 32768, 32769, 32768], &[0, 65535, 65535, 0], &[65535; 17], &narrow, &noise];
    for zero in [0, 32768, u16::MAX] {
        for per_code in [0.001, -0.001, 12.5, -12.5] {
            for offset in [0.0, 0.25, -10000.0, 10000.0] {
                let s = Scale { zero, per_code, offset };
                for record in records {
                    check(record, s, moments(record));
                }
            }
        }
    }
}

#[test]
fn merged_statistics_bound_the_volts_route_near_cancellation() {
    let record = [59998, 60000, 60001, 59999, 60002, 59997, 60003];
    for per_code in [0.001, -0.001] {
        let offset = 60000.0 * per_code;
        let s = Scale { zero: 0, per_code, offset };
        assert_eq!(volt(60000, s), 0.0);
        for split in 0..=record.len() {
            let merged = moments(&record[..split]).merge(&moments(&record[split..]));
            check(&record, s, merged);
        }
    }
}

#[test]
fn equal_moments_can_give_different_volts_means() {
    let (a, b) = ([0, 0, 3, 3, 4], [0, 1, 1, 4, 4]);
    let s = Scale { zero: 0, per_code: 0.001, offset: 1.0 };
    assert_eq!(moments(&a), moments(&b));
    assert_ne!(reference(&a, s).mean, reference(&b, s).mean);
    check(&a, s, moments(&a));
    check(&b, s, moments(&b));
}

#[test]
fn no_values_without_samples_or_a_finite_scale() {
    let s = Scale { zero: 0, per_code: 0.001, offset: 0.0 };
    assert_eq!(Moments::default(), Moments::EMPTY);
    assert_eq!(Moments::EMPTY.values(s), None);
    let m = moments(&[1, 2]);
    assert_eq!(m.values(Scale { offset: f32::NAN, ..s }), None);
    assert_eq!(m.values(Scale { per_code: f32::INFINITY, ..s }), None);
}

#[test]
fn no_values_when_an_extreme_overflows_f32_but_the_sums_do_not() {
    // volts of code 1 are finite and of code 2 overflow f32; the f64 mean, RMS and standard deviation of both stay
    // finite, so only the check of the extremes can give None
    for per_code in [f32::MAX, -f32::MAX] {
        let s = Scale { zero: 0, per_code, offset: 0.0 };
        assert!(volt(1, s).is_finite() && volt(2, s).is_infinite());
        assert!(moments(&[1, 1]).values(s).is_some());
        // a positive scale overflows the largest volts, a negative one the smallest
        assert_eq!(moments(&[1, 2]).values(s), None, "{s:?}");
    }
}
