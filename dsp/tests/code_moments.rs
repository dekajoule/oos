// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::codes::{volt, Scale};
use oos_dsp::kernels::min_max;

#[derive(Default, Debug, PartialEq)]
struct Moments {
    count: u64,
    sum: u64,
    squares: u128,
}

impl Moments {
    fn merge(&self, other: &Self) -> Self {
        Self { count: self.count + other.count, sum: self.sum + other.sum, squares: self.squares + other.squares }
    }

    fn add(&mut self, code: u16, count: u64) {
        self.count += count;
        self.sum += u64::from(code) * count;
        self.squares += u128::from(code).pow(2) * u128::from(count);
    }
}

#[test]
fn full_scale_at_the_record_and_grant_limits() {
    // DHO DEPTHS and batch_plan: even the product of their independent ceilings fits.
    // In u64, squares would overflow after floor((2^64-1)/65535^2) full-scale samples.
    let limit = u64::MAX / u64::from(u16::MAX).pow(2);
    assert_eq!(limit, 4_295_098_371);
    let mut m = Moments::default();
    for _ in 0..1000 {
        m.add(u16::MAX, 125_000_000);
    }
    let mut left = Moments::default();
    let mut right = Moments::default();
    left.add(u16::MAX, limit + 1);
    right.add(u16::MAX, m.count - left.count);
    assert_eq!(left.merge(&right), m);
    assert_eq!(m.count, 125_000_000_000);
    assert_eq!(m.sum, 8_191_875_000_000_000);
    assert_eq!(m.squares, 536_854_528_125_000_000_000);
    // The widened products used for the variance also fit at this ceiling.
    assert_eq!(u128::from(m.count) * m.squares, u128::from(m.sum).pow(2));
}

// Vmin, Vmax, Vavg and Vrms as in framestats::Values::of: volt rounds twice in f32,
// then each square is exact in f64. The eight partial sums are reduced in lane order.
fn reference(codes: &[u16], s: Scale) -> Option<(f32, f32, f64, f64)> {
    if codes.len() < 4 {
        return None;
    }
    let volts: Vec<_> = codes.iter().map(|&x| volt(x, s)).collect();
    let (min, max) = min_max(&volts);
    let (mut sum, mut squares) = ([0.0; 8], [0.0; 8]);
    for (i, &v) in volts.iter().enumerate() {
        let v = f64::from(v);
        sum[i % 8] += v;
        squares[i % 8] += v * v;
    }
    let n = volts.len() as f64;
    Some((min, max, sum.iter().sum::<f64>() / n, (squares.iter().sum::<f64>() / n).sqrt()))
}

fn moments(codes: &[u16]) -> Moments {
    let mut m = Moments::default();
    for &code in codes {
        m.add(code, 1);
    }
    m
}

fn check(codes: &[u16], s: Scale, m: Moments) {
    let Some((min, max, avg, rms)) = reference(codes, s) else {
        assert!(m.count < 4);
        return;
    };
    let (lo, hi) = (*codes.iter().min().unwrap(), *codes.iter().max().unwrap());
    let endpoints = if s.per_code < 0.0 { (hi, lo) } else { (lo, hi) };
    assert_eq!((volt(endpoints.0, s), volt(endpoints.1, s)), (min, max));

    let p = f64::from(s.per_code);
    let n = m.count as f64;
    let centered = i128::from(m.sum) - i128::from(s.zero) * i128::from(m.count);
    let mean = centered as f64 / n * p - f64::from(s.offset);
    let variance_numer = u128::from(m.count) * m.squares - u128::from(m.sum).pow(2);
    let sd = (variance_numer as f64).sqrt() / n * p.abs();
    let magnitude = (mean * mean + sd * sd).sqrt();

    // A bounds the unrounded product, B the final volts. With unit roundoff u, volt's two
    // roundings cost <= u*A + u*(B+u*A). Mean and normalized L2 norm are both 1-Lipschitz
    // in max sample error. For normal finite intermediates, gamma(k) <= 2*k*u64 at
    // these sizes. Each reference path has ceil(n/8)+8 adds, division and (RMS) sqrt.
    // Positive square sums have relative error, and sqrt only reduces it. The exact centered
    // integers on the moments path leave fewer than 16 rounded operations, with absolute
    // scale <= B (including cancellation in mean). Allow 2B for rounded input magnitudes.
    let a = f64::from(lo.abs_diff(s.zero).max(hi.abs_diff(s.zero))) * p.abs();
    let b = a + f64::from(s.offset).abs();
    let u = f64::from(f32::EPSILON) / 2.0;
    let bound = u * (a + b + u * a) + 2.0 * b * f64::EPSILON * (codes.len().div_ceil(8) + 26) as f64;
    assert!((mean - avg).abs() <= bound, "mean {mean} vs {avg}, bound {bound}");
    assert!((magnitude - rms).abs() <= bound, "RMS {magnitude} vs {rms}, bound {bound}");
}

#[test]
fn integer_statistics_bound_the_volts_route() {
    let mut state = 0x9e37_79b9u32;
    let noise: Vec<_> = (0..4099)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 16) as u16
        })
        .collect();
    for per_code in [0.001, -0.001] {
        for offset in [0.25, 10000.0] {
            let s = Scale { zero: 32768, per_code, offset };
            for record in [&[][..], &[32768; 9], &[32767, 32768, 32769, 32768], &[0, 65535, 65535, 0], &noise] {
                check(record, s, moments(record));
            }
        }
    }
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
    assert_ne!(reference(&a, s).unwrap().2, reference(&b, s).unwrap().2);
    check(&a, s, moments(&a));
    check(&b, s, moments(&b));
}
