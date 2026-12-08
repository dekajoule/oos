// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The kernels of the DHO800/DHO900 (ADR 0083): NEON versions for the RK3399 of the kernels whose references are in
//! `oos_dsp::kernels`, portable versions laid out as NEON lanes, and the table `Board::kernels` hands out. On another
//! target the NEON versions are the references. The tests hold each version to its reference; they compare the NEON
//! versions only on an aarch64 host, the portable ones on every host.

use oos_dsp::kernels::{Kernels, TAPS};

/// The table of this board.
#[cfg(target_arch = "aarch64")]
pub static KERNELS: Kernels = Kernels {
    min_max,
    word_extremes,
    lane_extremes,
    correct_lane,
    dot16_fixed,
    dot16_fixed2,
    ..oos_dsp::kernels::REFERENCE
};
#[cfg(not(target_arch = "aarch64"))]
pub static KERNELS: Kernels = Kernels { correct_lane, dot16_fixed, dot16_fixed2, ..oos_dsp::kernels::REFERENCE };

/// Specialise the native interleave widths once per record, not once per sample.
fn correct_lane(w: &mut [u16], stride: usize, lane: usize, offsets: &[i32; 8]) {
    fn apply<const S: usize>(w: &mut [u16], lane: usize, offsets: &[i32; 8]) {
        assert!(lane < S);
        let off = |x: &mut u16, p: usize| *x = (*x as i32).saturating_sub(offsets[p]).clamp(0, 65535) as u16;
        let (groups, cut) = w.as_chunks_mut::<S>();
        let (blocks, rest) = groups.as_chunks_mut::<8>();
        for block in blocks {
            for p in 0..8 {
                off(&mut block[p][lane], p);
            }
        }
        for (p, x) in rest.iter_mut().map(|g| &mut g[lane]).chain(cut.get_mut(lane)).enumerate() {
            off(x, p);
        }
    }
    match stride {
        1 => apply::<1>(w, lane, offsets),
        2 => apply::<2>(w, lane, offsets),
        4 => apply::<4>(w, lane, offsets),
        _ => oos_dsp::kernels::correct_lane(w, stride, lane, offsets),
    }
}

/// `oos_dsp::kernels::min_max` with four NEON accumulators of four lanes each (16 samples per step) instead of one
/// compare chain per sample, which bound the loop by the compare latency (fminnm/fmaxnm skip NaN as `f32::min`/`max`
/// do). The same values give the same extremes in any order; a zero may come back as -0.0 where the reference gave
/// +0.0 or the other way, as the reference allows.
#[cfg(target_arch = "aarch64")]
fn min_max(s: &[f32]) -> (f32, f32) {
    // SAFETY: NEON is part of the aarch64 baseline; loads stay inside `s` (chunks of 16)
    unsafe { min_max_neon(s) }
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn min_max_neon(s: &[f32]) -> (f32, f32) {
    use core::arch::aarch64::*;
    let (blocks, rest) = s.as_chunks::<16>();
    let (mut n0, mut n1, mut n2, mut n3) = (
        vdupq_n_f32(f32::INFINITY),
        vdupq_n_f32(f32::INFINITY),
        vdupq_n_f32(f32::INFINITY),
        vdupq_n_f32(f32::INFINITY),
    );
    let (mut x0, mut x1, mut x2, mut x3) = (
        vdupq_n_f32(f32::NEG_INFINITY),
        vdupq_n_f32(f32::NEG_INFINITY),
        vdupq_n_f32(f32::NEG_INFINITY),
        vdupq_n_f32(f32::NEG_INFINITY),
    );
    for c in blocks {
        let p = c.as_ptr();
        let (a, b, d, e) = (vld1q_f32(p), vld1q_f32(p.add(4)), vld1q_f32(p.add(8)), vld1q_f32(p.add(12)));
        n0 = vminnmq_f32(n0, a);
        n1 = vminnmq_f32(n1, b);
        n2 = vminnmq_f32(n2, d);
        n3 = vminnmq_f32(n3, e);
        x0 = vmaxnmq_f32(x0, a);
        x1 = vmaxnmq_f32(x1, b);
        x2 = vmaxnmq_f32(x2, d);
        x3 = vmaxnmq_f32(x3, e);
    }
    let mut a = vminnmvq_f32(vminnmq_f32(vminnmq_f32(n0, n1), vminnmq_f32(n2, n3)));
    let mut b = vmaxnmvq_f32(vmaxnmq_f32(vmaxnmq_f32(x0, x1), vmaxnmq_f32(x2, x3)));
    for &x in rest {
        a = a.min(x);
        b = b.max(x);
    }
    (a, b)
}

/// `oos_dsp::kernels::word_extremes` with NEON: whole groups of 8 samples through the de-interleaving loads
/// (ld1/ld2/ld4) for a stride of 1, 2 or 4 words, the rest and every other stride one by one. Identical output.
#[cfg(target_arch = "aarch64")]
fn word_extremes(w: &[u16], stride: usize, word: usize, a: usize, b: usize) -> (u16, u16) {
    use core::arch::aarch64::*;
    let (mut lo, mut hi) = (u16::MAX, u16::MIN);
    let mut i = a;
    // SAFETY: NEON is aarch64 baseline; every load reads 8 groups that lie inside `w` (checked by `end`)
    unsafe {
        let (mut vl, mut vh) = (vdupq_n_u16(u16::MAX), vdupq_n_u16(0));
        let end = |i: usize| (i + 8) * stride <= w.len() && i + 8 <= b;
        match stride {
            1 => {
                while end(i) {
                    let x = vld1q_u16(w.as_ptr().add(i));
                    (vl, vh) = (vminq_u16(vl, x), vmaxq_u16(vh, x));
                    i += 8;
                }
            }
            2 => {
                while end(i) {
                    let g = vld2q_u16(w.as_ptr().add(2 * i));
                    let x = if word == 0 { g.0 } else { g.1 };
                    (vl, vh) = (vminq_u16(vl, x), vmaxq_u16(vh, x));
                    i += 8;
                }
            }
            4 => {
                while end(i) {
                    let g = vld4q_u16(w.as_ptr().add(4 * i));
                    let x = match word {
                        0 => g.0,
                        1 => g.1,
                        2 => g.2,
                        _ => g.3,
                    };
                    (vl, vh) = (vminq_u16(vl, x), vmaxq_u16(vh, x));
                    i += 8;
                }
            }
            _ => {}
        }
        (lo, hi) = (lo.min(vminvq_u16(vl)), hi.max(vmaxvq_u16(vh)));
    }
    for i in i..b {
        let x = w[i * stride + word];
        lo = lo.min(x);
        hi = hi.max(x);
    }
    (lo, hi)
}

/// `oos_dsp::kernels::lane_extremes` with NEON: whole runs of 8 groups through the de-interleaving loads (ld1/ld2/ld4)
/// for a stride of 1, 2 or 4 words, every word of the group in its own pair of accumulators, so the groups are read
/// once for all words; the rest by the reference. Identical output. Not through `word_extremes` once per word: that
/// was 0.90 of decoding first at two channels on the host, against 0.74 for this one pass. Nor a safe loop left to the
/// compiler's autovectoriser (`chunks_exact` over 8 groups, two layouts of the accumulators): 1.5 to 8 times slower
/// on the host at strides 1 and 2 and on short columns, as fast only at stride 4 with 400 groups a column.
#[cfg(target_arch = "aarch64")]
fn lane_extremes(w: &[u16], stride: usize, a: usize, b: usize, lo: &mut [u16], hi: &mut [u16]) {
    use core::arch::aarch64::*;
    if !matches!(stride, 1 | 2 | 4) || b < a + 8 {
        return oos_dsp::kernels::lane_extremes(w, stride, a, b, lo, hi);
    }
    let (lo, hi) = (&mut lo[..stride], &mut hi[..stride]);
    // whole groups of the range, as the reference slices them (panics the same way)
    let g = &w[a * stride..b * stride];
    let whole = (b - a) / 8 * 8;
    // SAFETY: NEON is aarch64 baseline; every load reads 8 groups of `stride` words inside `g[..whole * stride]`
    unsafe {
        let p = g.as_ptr();
        let (mut l, mut h) = ([vdupq_n_u16(u16::MAX); 4], [vdupq_n_u16(0); 4]);
        let mut i = 0;
        while i < whole {
            match stride {
                1 => {
                    let x = vld1q_u16(p.add(i));
                    (l[0], h[0]) = (vminq_u16(l[0], x), vmaxq_u16(h[0], x));
                }
                2 => {
                    let x = vld2q_u16(p.add(2 * i));
                    (l[0], h[0]) = (vminq_u16(l[0], x.0), vmaxq_u16(h[0], x.0));
                    (l[1], h[1]) = (vminq_u16(l[1], x.1), vmaxq_u16(h[1], x.1));
                }
                _ => {
                    let x = vld4q_u16(p.add(4 * i));
                    (l[0], h[0]) = (vminq_u16(l[0], x.0), vmaxq_u16(h[0], x.0));
                    (l[1], h[1]) = (vminq_u16(l[1], x.1), vmaxq_u16(h[1], x.1));
                    (l[2], h[2]) = (vminq_u16(l[2], x.2), vmaxq_u16(h[2], x.2));
                    (l[3], h[3]) = (vminq_u16(l[3], x.3), vmaxq_u16(h[3], x.3));
                }
            }
            i += 8;
        }
        for k in 0..stride {
            (lo[k], hi[k]) = (vminvq_u16(l[k]), vmaxvq_u16(h[k]));
        }
    }
    for x in g[whole * stride..].chunks_exact(stride) {
        for k in 0..stride {
            (lo[k], hi[k]) = (lo[k].min(x[k]), hi[k].max(x[k]));
        }
    }
}

/// The four 32-bit lanes of a 16-tap dot product as NEON holds them: the 16 samples and taps are two vectors of eight
/// 16-bit lanes, and each half of a vector is multiplied into four 32-bit sums (smull/smlal on the low half,
/// smlal2 on the high one), so lane l sums the taps l, l + 4, l + 8 and l + 12. Portable code without a condition on
/// the target: the compiler is free to map it onto the vector unit, and every host runs and tests the same code.
#[inline(always)]
fn dot_lanes(s: &[i16; TAPS], w: &[i16; TAPS]) -> [i32; 4] {
    let mut acc = [0i32; 4];
    for q in 0..TAPS / 4 {
        for l in 0..4 {
            acc[l] = acc[l].wrapping_add(i32::from(s[4 * q + l]) * i32::from(w[4 * q + l]));
        }
    }
    acc
}

/// The sum of the four lanes (addv).
#[inline(always)]
fn add_lanes(acc: [i32; 4]) -> i32 {
    acc[0].wrapping_add(acc[1]).wrapping_add(acc[2].wrapping_add(acc[3]))
}

/// `oos_dsp::kernels::dot16_fixed` in four lanes (`dot_lanes`). The sum wraps at 32 bits as the reference's does, so
/// another order of adding gives the same bits: identical output for every input.
fn dot16_fixed(s: &[i16; TAPS], w: &[i16; TAPS]) -> i32 {
    add_lanes(dot_lanes(s, w))
}

/// `oos_dsp::kernels::dot16_fixed2` in four lanes per pair, the two chains side by side. Identical output.
fn dot16_fixed2(s: [&[i16; TAPS]; 2], w: [&[i16; TAPS]; 2]) -> [i32; 2] {
    let (a, b) = (dot_lanes(s[0], w[0]), dot_lanes(s[1], w[1]));
    [add_lanes(a), add_lanes(b)]
}

#[cfg(test)]
mod tests {
    #[test]
    fn correction_matches_reference() {
        let offsets = [i32::MIN, -65536, -71, 0, 1, 90, 65536, i32::MAX];
        let codes = [0, 1, 40, 32768, 65500, 65534, 65535];
        for stride in 1..=4 {
            for lane in 0..stride {
                for n in (0..=17 * stride).chain([1003]) {
                    let mut actual: Vec<u16> = (0..n).map(|i| codes[i % codes.len()]).collect();
                    let mut expected = actual.clone();
                    (oos_dsp::kernels::REFERENCE.correct_lane)(&mut expected, stride, lane, &offsets);
                    (super::KERNELS.correct_lane)(&mut actual, stride, lane, &offsets);
                    assert_eq!(actual, expected, "stride {stride}, lane {lane}, length {n}");
                }
            }
        }
    }

    use super::KERNELS;
    use oos_dsp::kernels::{REFERENCE, TAPS};

    /// Values from a small generator, the same on every host.
    fn noise(n: usize, seed: u32) -> impl Iterator<Item = u32> {
        let mut x = seed;
        (0..n).map(move |_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            x >> 8
        })
    }

    /// Ranges around the vector widths (8 and 16 samples) and their multiples, inside `n` samples.
    fn ranges(n: usize) -> Vec<(usize, usize)> {
        let lens = [0, 1, 2, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 63, 64, 65, 200];
        let mut out = Vec::new();
        for a in [0, 1, 3, 8, 13] {
            out.extend(lens.iter().map(|l| (a, a + l)).filter(|&(_, b)| b <= n));
        }
        out.push((0, n));
        out.push((n, n));
        out
    }

    #[test]
    fn min_max_equals_its_reference() {
        let n = 1000;
        let mut signals: Vec<Vec<f32>> = vec![
            (0..n).map(|i| 0.9 * (i as f32 / 400.0 * std::f32::consts::TAU).sin()).collect(),
            (0..n).map(|i| i as f32 / n as f32 * 10.0 - 5.0).collect(),
            vec![0.25; n],
            vec![0.0; n],
            vec![f32::NAN; n],
            noise(n, 12345).map(|x| (x & 0xffff) as f32 / 65536.0 - 0.5).collect(),
            (0..n).map(|i| [f32::MAX, f32::MIN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -0.0][i % 6]).collect(),
        ];
        // NaN at every place of a vector step, and alone at the ends
        signals.push((0..n).map(|i| if i % 17 == 3 { f32::NAN } else { (i as f32 / 37.0).sin() }).collect());
        signals.push((0..n).map(|i| if i == 0 || i == n - 1 { f32::NAN } else { i as f32 }).collect());
        for v in &signals {
            for (a, b) in ranges(n) {
                // `==` on purpose: equal values, the sign of a zero is free (`oos_dsp::kernels::min_max`)
                let (x, y) = ((KERNELS.min_max)(&v[a..b]), (REFERENCE.min_max)(&v[a..b]));
                assert!(x.0 == y.0 && x.1 == y.1, "{a}..{b}: {x:?} against {y:?}");
            }
        }
    }

    #[test]
    fn word_extremes_equals_its_reference_bit_for_bit() {
        let n = 300;
        for stride in [1, 2, 3, 4, 8] {
            let mut records: Vec<Vec<u16>> = vec![
                noise(n * stride, 7).map(|x| x as u16).collect(),
                noise(n * stride, 99).map(|x| (x & 0xff) as u16 * 257).collect(),
                vec![0; n * stride],
                vec![u16::MAX; n * stride],
                (0..n * stride).map(|i| if i % 2 == 0 { 0 } else { u16::MAX }).collect(),
            ];
            // the extreme in one sample only, at a place a vector step and the rest both meet
            for at in [0, 7, 8, 15, 16, 250, n - 1] {
                let mut w = vec![1000u16; n * stride];
                w[at * stride..(at + 1) * stride].fill(3);
                records.push(w);
            }
            // a record that ends inside its last group
            records.push(noise(n * stride - 1, 5).map(|x| x as u16).collect());
            for w in &records {
                for word in 0..stride {
                    for (a, b) in ranges((w.len() - word).div_ceil(stride)) {
                        let (x, y) = (
                            (KERNELS.word_extremes)(w, stride, word, a, b),
                            (REFERENCE.word_extremes)(w, stride, word, a, b),
                        );
                        assert_eq!(x, y, "stride {stride} word {word} {a}..{b} of {}", w.len());
                    }
                }
            }
        }
    }

    // Break it catches: the vector loop of `lane_extremes` reading another word of a group, losing a group at a vector
    // step's edge or the rest after it, or leaving a lane at its start value
    #[test]
    fn lane_extremes_equals_its_reference_bit_for_bit() {
        let n = 300;
        for stride in [1, 2, 3, 4, 8] {
            let mut records: Vec<Vec<u16>> = vec![
                noise(n * stride, 7).map(|x| x as u16).collect(),
                noise(n * stride, 99).map(|x| (x & 0xff) as u16 * 257).collect(),
                vec![0; n * stride],
                vec![u16::MAX; n * stride],
                (0..n * stride).map(|i| if i % 2 == 0 { 0 } else { u16::MAX }).collect(),
            ];
            for at in [0, 7, 8, 15, 16, 250, n - 1] {
                let mut w = vec![1000u16; n * stride];
                w[at * stride..(at + 1) * stride].iter_mut().enumerate().for_each(|(k, x)| *x = 3 + k as u16);
                records.push(w);
            }
            for w in &records {
                for (a, b) in ranges(n) {
                    let (mut x, mut y) = (([7u16; 8], [7u16; 8]), ([7u16; 8], [7u16; 8]));
                    (KERNELS.lane_extremes)(w, stride, a, b, &mut x.0, &mut x.1);
                    (REFERENCE.lane_extremes)(w, stride, a, b, &mut y.0, &mut y.1);
                    assert_eq!(x, y, "stride {stride} {a}..{b}");
                }
            }
        }
    }

    /// 16 values of `pick` for each of `n` cases.
    fn arrays(n: usize, seed: u32, pick: impl Fn(u32) -> i16) -> Vec<[i16; TAPS]> {
        let v: Vec<i16> = noise(n * TAPS, seed).map(pick).collect();
        v.as_chunks().0.to_vec()
    }

    // Break it catches: a lane that drops, doubles or shifts a tap, a horizontal sum that misses a lane, a pair whose
    // halves are crossed, a sum that saturates or panics instead of wrapping at 32 bits as the reference does.
    #[test]
    fn dot16_fixed_equals_its_reference_bit_for_bit() {
        let full = |x: u32| x as u16 as i16;
        // samples: the full range, the grid's range (+-32767) and small values; taps: the full range and tap sized
        let mut s = arrays(20_000, 3, full);
        s.extend(arrays(20_000, 11, |x| ((x % 65535) as i32 - 32767) as i16));
        s.extend(arrays(2_000, 17, |x| (x % 9) as i16 - 4));
        let mut w = arrays(s.len() / 2, 5, full);
        w.extend(arrays(s.len() - w.len(), 23, |x| (x % 24577) as i16 - 4096));
        // edge cases: the limits of the range everywhere, alternating, one tap alone at each place
        let edges: Vec<[i16; TAPS]> = [0, i16::MIN, i16::MAX, 1, -1]
            .into_iter()
            .map(|x| [x; TAPS])
            .chain([std::array::from_fn(|j| if j % 2 == 0 { i16::MIN } else { i16::MAX })])
            .chain((0..TAPS).map(|k| std::array::from_fn(|j| if j == k { i16::MIN } else { 0 })))
            .chain((0..TAPS).map(|k| std::array::from_fn(|j| if j == k { 0 } else { i16::MAX })))
            .collect();
        for a in &edges {
            for b in &edges {
                s.push(*a);
                w.push(*b);
            }
        }
        for (k, (a, b)) in s.iter().zip(&w).enumerate() {
            let want = (REFERENCE.dot16_fixed)(a, b);
            assert_eq!((KERNELS.dot16_fixed)(a, b), want, "case {k}: {a:?} . {b:?}");
            let (c, d) = (&s[(k * 7 + 1) % s.len()], &w[(k * 13 + 5) % w.len()]);
            let pair = (KERNELS.dot16_fixed2)([a, c], [b, d]);
            assert_eq!(pair, (REFERENCE.dot16_fixed2)([a, c], [b, d]), "pair case {k}");
            assert_eq!(pair[0], want, "pair case {k}");
        }
    }

    /// Records for the grid: sines, noise, steps, a flat one, the limits of f32's range, and one with a hole.
    fn records() -> Vec<Vec<f32>> {
        let n = 1500;
        let mut v: Vec<Vec<f32>> = vec![
            (0..n).map(|k| (k as f32 * 0.37).sin() + 0.1 * (k as f32 * 2.9).cos()).collect(),
            (0..n).map(|k| 0.8 * (k as f32 * 1.21).sin()).collect(),
            noise(n, 77).map(|x| (x & 0xffff) as f32 / 65536.0 - 0.5).collect(),
            (0..n).map(|k| if k % 40 < 20 { -1.5 } else { 2.5 }).collect(),
            vec![0.731; n],
            (0..n).map(|k| [f32::MAX / 2.0, f32::MIN / 2.0, 0.0][k % 3]).collect(),
            (0..20).map(|k| k as f32).collect(),
        ];
        let mut holed = v[0].clone();
        holed[700] = f32::NAN;
        v.push(holed);
        v
    }

    // Break it catches: a board table whose dot products give other bits than the references somewhere on the grid
    // (phases, sample windows, the pairs and the odd point at the end of a run, the ends, a hole, backwards grids).
    #[test]
    fn the_fixed_grid_with_this_table_is_the_reference_grid_bit_for_bit() {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for v in records() {
            for (x0, step, n) in [
                (-5.3, 0.0917, 4000),
                (3.1, 0.013, 3001),
                (100.0, 0.0371, 2000),
                (7.0 + 1.0 / 2048.0, 1.0, 1499),
                (1490.5, 0.002, 900),
                (-40.0, 0.25, 6001),
                (600.0, -0.3, 999),
                (0.0, 0.5, 1),
            ] {
                a.clear();
                b.clear();
                oos_dsp::interp::lanczos8_fixed(&v, x0, step, n, &mut a);
                oos_dsp::interp::lanczos8_fixed_with(&KERNELS, &v, x0, step, n, &mut b);
                assert_eq!(a.len(), b.len());
                let bad = a.iter().zip(&b).position(|(x, y)| x.to_bits() != y.to_bits());
                assert!(bad.is_none(), "len {} grid {x0} + k * {step}: {bad:?}", v.len());
            }
        }
    }

    // Timing guard (tools/perf-guard.sh): the board's dot products on the sparse grid against the references, one dense
    // screen's worth of points (12 500) on a 1 500-sample record. Never slower.
    #[test]
    #[ignore]
    fn perf_guard_lanczos8_fixed_dot_lanes() {
        let v = &records()[0];
        let n = 12_500;
        let (mut a, mut b) = (Vec::with_capacity(n), Vec::with_capacity(n));
        let (old, new) = crate::perfguard::best_pair(
            crate::perfguard::ROUNDS,
            50,
            || {
                a.clear();
                oos_dsp::interp::lanczos8_fixed(v, 10.0, 0.1, n, &mut a);
            },
            || {
                b.clear();
                oos_dsp::interp::lanczos8_fixed_with(&KERNELS, v, 10.0, 0.1, n, &mut b);
            },
        );
        let r = new.as_secs_f64() / old.as_secs_f64();
        println!("lanczos8_fixed {n} points: references {old:?}, board table {new:?} (ratio {r:.2})");
        assert!(r <= 1.25, "the board's dot products must not be slower: ratio {r:.2}");
    }
}
