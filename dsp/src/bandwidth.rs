// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Bandwidth measurement of the scope's own front end (docs/bandwidth-test.md):
//!
//! - **Equivalent-time folding**: a periodic signal sampled for a long record is sorted by its phase `t mod T` into
//!   many bins. The picture then has a much finer time step than the sample period, even for signals above Nyquist
//!   (the samples alias, the folding undoes it). It needs the true period, which `tone` and `unalias` give from the
//!   strongest tone of the record plus a rough frequency hint.
//! - **Step response**: from a fast edge (a square wave from a pulse generator), the 10-90 % rise time, the overshoot,
//!   and the magnitude response |H(f)| as the FFT of the edge's derivative, normalised to DC, with its -3 dB point.

use crate::bode::{sine_fit_checked, SAMPLE_BATCH};
use crate::math::fft;

const SEED_SAMPLES: usize = 1 << 17;
const MAX_BINS: usize = 5000;

/// The caller requested cancellation at a checkpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cancelled;

/// The fitted frequency, folded picture interval and step response of a periodic input.
#[derive(Debug, PartialEq)]
pub struct Measurement {
    pub frequency_hz: f64,
    pub picture_step: f64,
    pub response: StepResponse,
}

/// Measure a periodic step with 4 to 5000 bins. A positive hint selects the nearest unaliased frequency.
/// Returns `Ok(None)` when there is no valid response, or `Err(Cancelled)` when `is_cancelled` returns true.
/// The callback runs before input, between stages and at least once per 4096 acquisition sample visits.
/// Each FFT is indivisible, with at most 524288 complex entries for the seed and 32768 for the step.
pub fn measure(
    v: &[f32],
    dt: f64,
    hint_hz: f64,
    bins: usize,
    mut is_cancelled: impl FnMut() -> bool,
) -> Result<Option<Measurement>, Cancelled> {
    let mut checkpoint = || if is_cancelled() { Err(Cancelled) } else { Ok(()) };
    checkpoint()?;
    if !(4..=MAX_BINS).contains(&bins) {
        return Ok(None);
    }
    let alias = tone_checked(v, dt, &mut checkpoint)?;
    checkpoint()?;
    let Some(alias) = alias else { return Ok(None) };
    let frequency_hz = if hint_hz > 0.0 { unalias(alias, 1.0 / dt, hint_hz) } else { alias };
    let folded = fold_checked(v, dt, 1.0 / frequency_hz, bins, &mut checkpoint)?;
    checkpoint()?;
    let Some((picture, picture_step)) = folded else { return Ok(None) };
    let response = step_response_checked(&picture, picture_step, &mut checkpoint)?;
    checkpoint()?;
    Ok(response.map(|response| Measurement { frequency_hz, picture_step, response }))
}

/// Frequency (Hz, 0..fs/2) of the strongest tone of `v`: FFT peak over the first 2^17 samples (Hann window,
/// zero-padded 4x, parabolic interpolation), then refined by the phase drift between sine fits on the two halves of
/// ever longer parts of the record (doubling up to the whole record, so the phase difference never wraps). For a
/// periodic signal above Nyquist this is its alias. The cost stays O(n) for long records.
pub fn tone(v: &[f32], dt: f64) -> Option<f64> {
    tone_checked(v, dt, &mut || Ok(())).ok().flatten()
}

fn tone_checked(
    v: &[f32],
    dt: f64,
    checkpoint: &mut impl FnMut() -> Result<(), Cancelled>,
) -> Result<Option<f64>, Cancelled> {
    if v.len() < 64 || dt <= 0.0 {
        return Ok(None);
    }
    let n0 = v.len().min(SEED_SAMPLES);
    let head = &v[..n0];
    let mut sum = -0.0; // the identity of the original f64 sum
    for samples in head.chunks(SAMPLE_BATCH) {
        checkpoint()?;
        sum = samples.iter().fold(sum, |sum, &x| sum + x as f64);
    }
    let mean = sum / n0 as f64;
    checkpoint()?;
    let m = (n0 * 4).next_power_of_two();
    let (mut re, mut im) = (vec![0.0; m], vec![0.0; m]);
    for (batch, samples) in head.chunks(SAMPLE_BATCH).enumerate() {
        checkpoint()?;
        let start = batch * SAMPLE_BATCH;
        for (i, &x) in samples.iter().enumerate() {
            let k = start + i;
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * k as f64 / (n0 - 1) as f64).cos();
            re[k] = (x as f64 - mean) * w;
        }
    }
    checkpoint()?;
    fft(&mut re, &mut im);
    checkpoint()?;
    let mag = |i: usize| (re[i] * re[i] + im[i] * im[i]).sqrt();
    let k = peak_bin(m, mag, checkpoint)?;
    checkpoint()?;
    let (a, b, c) = (mag(k - 1).ln(), mag(k).ln(), mag(k + 1).ln());
    let d = if (a - 2.0 * b + c).abs() > 1e-30 { 0.5 * (a - c) / (a - 2.0 * b + c) } else { 0.0 };
    let mut f = (k as f64 + d) / (m as f64 * dt);
    let mut len = n0;
    loop {
        // A sin(w t + phi) fitted at a slightly wrong w shows the phase of the segment's middle. The second half
        // starts h samples later, so its phase is ahead by w_true h dt: dphi = (w_true - w) h dt.
        let h = len / 2;
        for _ in 0..2 {
            let (Some(p1), Some(p2)) =
                (sine_fit_checked(&v[..h], dt, f, checkpoint)?, sine_fit_checked(&v[h..2 * h], dt, f, checkpoint)?)
            else {
                break;
            };
            let expect = 2.0 * std::f64::consts::PI * f * h as f64 * dt;
            let dphi = ((p2.1 - p1.1) - expect + std::f64::consts::PI).rem_euclid(2.0 * std::f64::consts::PI)
                - std::f64::consts::PI;
            f += dphi / (2.0 * std::f64::consts::PI * h as f64 * dt);
        }
        if len == v.len() {
            break;
        }
        len = (len * 2).min(v.len());
    }
    Ok(Some(f))
}

/// The strongest bin of an FFT of `m` points in 2..m/2-1, the last of equal ones (as `max_by`), with a checkpoint per
/// 2048 bins (two magnitudes per comparison).
fn peak_bin(
    m: usize,
    mag: impl Fn(usize) -> f64,
    checkpoint: &mut impl FnMut() -> Result<(), Cancelled>,
) -> Result<usize, Cancelled> {
    let mut k = 2;
    let end = m / 2 - 1;
    let peak_batch = SAMPLE_BATCH / 2;
    for start in (3..end).step_by(peak_batch) {
        checkpoint()?;
        for i in start..(start + peak_batch).min(end) {
            if mag(k).total_cmp(&mag(i)).is_le() {
                k = i;
            }
        }
    }
    Ok(k)
}

/// True frequency of a tone seen at the alias `f_alias` when sampled at `fs`: the candidate `n fs +- f_alias` nearest
/// to `hint` (the hint must be within fs/4 of the truth).
pub fn unalias(f_alias: f64, fs: f64, hint: f64) -> f64 {
    let n = (hint / fs).round();
    [n * fs + f_alias, n * fs - f_alias, (n + 1.0) * fs - f_alias, (n - 1.0) * fs + f_alias]
        .into_iter()
        .filter(|f| *f > 0.0)
        .min_by(|a, b| (a - hint).abs().total_cmp(&(b - hint).abs()))
        .unwrap_or(f_alias)
}

/// Equivalent-time picture of a periodic signal: every sample goes to bin `floor(bins * frac(t / period))`, the bin
/// value is the mean; empty bins are interpolated from their neighbours (cyclically). Returns the bins (one period,
/// starting at phase 0 of the record) and their time step `period / bins`. None if fewer samples than bins.
fn fold_checked(
    v: &[f32],
    dt: f64,
    period: f64,
    bins: usize,
    checkpoint: &mut impl FnMut() -> Result<(), Cancelled>,
) -> Result<Option<(Vec<f32>, f64)>, Cancelled> {
    if bins < 4 || period <= 0.0 || v.len() < bins {
        return Ok(None);
    }
    let (mut sum, mut cnt) = (vec![0.0f64; bins], vec![0u32; bins]);
    for (batch, samples) in v.chunks(SAMPLE_BATCH).enumerate() {
        checkpoint()?;
        let start = batch * SAMPLE_BATCH;
        for (i, &x) in samples.iter().enumerate() {
            let k = start + i;
            if !x.is_finite() {
                continue;
            }
            let ph = (k as f64 * dt / period).fract();
            let b = ((ph * bins as f64) as usize).min(bins - 1);
            sum[b] += x as f64;
            cnt[b] += 1;
        }
    }
    checkpoint()?;
    let mut filled = Vec::with_capacity(bins);
    filled.extend((0..bins).filter(|&b| cnt[b] > 0));
    if filled.len() < bins / 4 {
        return Ok(None);
    }
    let mut out = vec![0.0f32; bins];
    for &b in &filled {
        out[b] = (sum[b] / cnt[b] as f64) as f32;
    }
    // empty bins: linear between the nearest filled bins on both sides (cyclic)
    for i in 0..filled.len() {
        let (a, b) = (filled[i], filled[(i + 1) % filled.len()]);
        let gap = (b + bins - a) % bins;
        for j in 1..gap {
            let t = j as f32 / gap as f32;
            out[(a + j) % bins] = out[a] * (1.0 - t) + out[b] * t;
        }
    }
    Ok(Some((out, period / bins as f64)))
}

/// The step response of a measurement.
#[derive(Clone, Debug, PartialEq)]
pub struct StepResponse {
    /// 10-90 % rise time (s)
    pub rise: f64,
    /// overshoot above the final level (% of the step)
    pub overshoot: f64,
    /// low and high level (V)
    pub levels: (f64, f64),
    /// first frequency where |H| falls below -3 dB, interpolated
    pub f3db: Option<f64>,
    /// 0.35 / rise: the bandwidth of a Gaussian-like response with this rise time
    pub bw_from_rise: f64,
    /// |H(f)| in dB relative to DC, up to the Nyquist frequency of the picture
    pub mag: Vec<(f64, f64)>,
    /// the edge as used (the segment around the rising edge), for display
    pub edge: Vec<f32>,
    /// index of the 50 % crossing in `edge`
    pub edge_at: usize,
}

/// Step response of one period of a square wave (or any picture with one clean rising edge between two flat
/// levels), time step `dt`. The picture is treated as periodic: the segment from a quarter period before to a
/// quarter period after the rising edge is used (for a 50 % square wave that stays on the two plateaus).
fn step_response_checked(
    v: &[f32],
    dt: f64,
    checkpoint: &mut impl FnMut() -> Result<(), Cancelled>,
) -> Result<Option<StepResponse>, Cancelled> {
    let n = v.len();
    if n < 16 || dt <= 0.0 {
        return Ok(None);
    }
    let (min, max) = v.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), &x| (a.min(x), b.max(x)));
    // levels: means of the halves around the middle, without the edges (25 / 75 % of the range)
    // The two ranges are disjoint, so their samples fit in one picture-sized buffer.
    let mut plateau = Vec::with_capacity(n);
    plateau.extend(v.iter().filter(|&&x| x < min + (max - min) * 0.25).map(|&x| x as f64));
    let low_count = plateau.len();
    plateau.extend(v.iter().filter(|&&x| x > min + (max - min) * 0.75).map(|&x| x as f64));
    let (lo_v, hi_v) = plateau.split_at(low_count);
    if lo_v.is_empty() || hi_v.is_empty() {
        return Ok(None);
    }
    let (lo, hi) = (lo_v.iter().sum::<f64>() / lo_v.len() as f64, hi_v.iter().sum::<f64>() / hi_v.len() as f64);
    let amp = hi - lo;
    if amp <= 0.0 {
        return Ok(None);
    }
    let at = |i: isize| v[i.rem_euclid(n as isize) as usize] as f64;
    // the rising 50 % crossing, of the rising edge found with hysteresis: from a point below 30 % to the first one above
    // 70 %, then back to the last 50 % crossing before it. The first crossing of the middle alone was now and then noise
    // on the falling edge stepping back up, with no 90 % crossing after it: no edge (a DHO924S, a 71.3 kHz square folded
    // on 50000 bins, about one fold in 300)
    let mid = (lo + hi) / 2.0;
    let (low, high) = (lo + 0.3 * amp, lo + 0.7 * amp);
    let Some(start) = (0..n as isize).find(|&i| at(i) < low) else { return Ok(None) };
    let Some(up) = (start + 1..=start + n as isize).find(|&i| at(i) > high) else { return Ok(None) };
    let Some(e) = (start + 1..=up).rev().find(|&i| at(i - 1) < mid && at(i) >= mid) else { return Ok(None) };
    let q = (n / 4) as isize;
    let seg: Vec<f64> = (e - q..e + q).map(at).collect();
    let c = q as usize; // the crossing in seg
                        // 10 / 90 % crossings around the edge, interpolated
    let cross = |level: f64, from: usize, back: bool| -> Option<f64> {
        let lv = lo + level * amp;
        if back {
            (1..=from)
                .rev()
                .find(|&i| seg[i - 1] < lv && seg[i] >= lv)
                .map(|i| i as f64 - 1.0 + (lv - seg[i - 1]) / (seg[i] - seg[i - 1]))
        } else {
            (from..seg.len())
                .find(|&i| i > 0 && seg[i - 1] < lv && seg[i] >= lv)
                .map(|i| i as f64 - 1.0 + (lv - seg[i - 1]) / (seg[i] - seg[i - 1]))
        }
    };
    let Some(t10) = cross(0.1, c, true) else { return Ok(None) };
    let Some(t90) = cross(0.9, c.saturating_sub(1), false) else { return Ok(None) };
    let rise = (t90 - t10) * dt;
    let peak = seg[c..].iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let overshoot = ((peak - hi) / amp * 100.0).max(0.0);
    // impulse response = derivative of the step, tapered at the segment ends (cosine over the outer 10 %)
    let len = seg.len() - 1;
    let taper = (len / 10).max(1);
    let h: Vec<f64> = (0..len)
        .map(|i| {
            let d = seg[i + 1] - seg[i];
            let edge = i.min(len - 1 - i);
            if edge < taper {
                d * 0.5 * (1.0 - (std::f64::consts::PI * edge as f64 / taper as f64).cos())
            } else {
                d
            }
        })
        .collect();
    checkpoint()?;
    let m = (len * 8).next_power_of_two();
    let (mut re, mut im) = (vec![0.0; m], vec![0.0; m]);
    re[..len].copy_from_slice(&h);
    checkpoint()?;
    fft(&mut re, &mut im);
    checkpoint()?;
    let dc = (re[0] * re[0] + im[0] * im[0]).sqrt();
    if dc <= 0.0 {
        return Ok(None);
    }
    let mag: Vec<(f64, f64)> = (0..=m / 2)
        .map(|k| (k as f64 / (m as f64 * dt), 20.0 * ((re[k] * re[k] + im[k] * im[k]).sqrt() / dc).max(1e-12).log10()))
        .collect();
    let f3db = mag
        .windows(2)
        .find(|w| w[0].1 >= -3.0 && w[1].1 < -3.0)
        .map(|w| w[0].0 + (w[1].0 - w[0].0) * (w[0].1 + 3.0) / (w[0].1 - w[1].1));
    Ok(Some(StepResponse {
        rise,
        overshoot,
        levels: (lo, hi),
        f3db,
        bw_from_rise: 0.35 / rise,
        mag,
        edge: seg.iter().map(|&x| x as f32).collect(),
        edge_at: c,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Square wave (period `t`, levels 0/1) through a single-pole low-pass of corner `fc`, sampled every `dt` from
    /// `t0`, with a small deterministic noise.
    fn rc_square(n: usize, dt: f64, t: f64, fc: f64, t0: f64) -> Vec<f32> {
        let tau = 1.0 / (2.0 * std::f64::consts::PI * fc);
        (0..n)
            .map(|k| {
                let tt = t0 + k as f64 * dt;
                let ph = (tt / t).fract() * t;
                let half = t / 2.0;
                let y = if ph < half { 1.0 - (-ph / tau).exp() } else { (-(ph - half) / tau).exp() };
                let noise = ((k as f64 * 12.9898).sin() * 43758.5453).fract() - 0.5;
                (y + noise * 0.004) as f32
            })
            .collect()
    }

    /// The stages as the callers composed them before `measure`, without checkpoints.
    fn fold(v: &[f32], dt: f64, period: f64, bins: usize) -> Option<(Vec<f32>, f64)> {
        fold_checked(v, dt, period, bins, &mut || Ok(())).unwrap()
    }

    fn step_response(v: &[f32], dt: f64) -> Option<StepResponse> {
        step_response_checked(v, dt, &mut || Ok(())).unwrap()
    }

    /// Break it catches (a DHO924S, a 71.3 kHz square folded on 50000 bins, about one fold in 300 with no edge): noise
    /// on the falling edge stepping back up across the middle was taken for the rising edge, and no 90 % crossing came
    /// after it. The rising edge is found with hysteresis.
    #[test]
    fn noise_on_the_falling_edge_is_not_the_rising_edge() {
        let n = 1000;
        // high, a falling edge with a step back up across the middle, low, a rising edge of 20 bins, high
        let mut v: Vec<f32> = (0..n).map(|i| if (300..700).contains(&i) { 0.0 } else { 1.0 }).collect();
        v[300..306].copy_from_slice(&[0.8, 0.45, 0.4, 0.56, 0.3, 0.1]);
        for (j, x) in v[700..720].iter_mut().enumerate() {
            *x = j as f32 / 20.0;
        }
        let r = step_response(&v, 1e-9).expect("the rising edge");
        // 10 to 90 % of a 20-bin ramp: 16 bins
        assert!((r.rise - 16e-9).abs() < 0.6e-9, "rise {}", r.rise);
        // the edge is the ramp's middle, not the step back up on the falling edge
        let (a, b) = (r.edge[r.edge_at - 1], r.edge[r.edge_at]);
        assert!(a < b && (0.4..0.65).contains(&b), "edge at {a} -> {b}");
        assert!(r.edge[r.edge_at + 10] > 0.9 && r.edge[r.edge_at - 12] < 0.1);
    }

    #[test]
    fn tone_and_unalias() {
        // 400 MHz sampled at 312.5 MSa/s: alias at 87.5 MHz
        let dt = 1.0 / 312.5e6;
        let v: Vec<f32> =
            (0..200_000).map(|k| (2.0 * std::f64::consts::PI * 400.0123e6 * k as f64 * dt).sin() as f32).collect();
        let fa = tone(&v, dt).unwrap();
        assert!((fa - 87.5123e6).abs() < 0.05, "alias {}", fa);
        let f = unalias(fa, 312.5e6, 410e6);
        assert!((f - 400.0123e6).abs() < 1.0, "{}", f);
        assert_eq!(unalias(10e6, 1.25e9, 9e6), 10e6);
    }

    #[test]
    fn folding_recovers_a_sine_above_nyquist() {
        let (dt, f) = (1.0 / 312.5e6, 400.0123e6);
        let v: Vec<f32> = (0..400_000).map(|k| (2.0 * std::f64::consts::PI * f * k as f64 * dt).sin() as f32).collect();
        let ft = unalias(tone(&v, dt).unwrap(), 1.0 / dt, 410e6);
        let (w, step) = fold(&v, dt, 1.0 / ft, 200).unwrap();
        assert!((ft - f).abs() < 1.0);
        assert!((step - 1.0 / f / 200.0).abs() < 1e-15);
        // the folded period is the sine (phase 0 at the record start), within 2 %
        for (i, &x) in w.iter().enumerate() {
            let want = (2.0 * std::f64::consts::PI * (i as f64 + 0.5) / 200.0).sin();
            assert!((x as f64 - want).abs() < 0.02, "bin {}: {} vs {}", i, x, want);
        }
    }

    #[test]
    fn step_response_of_a_single_pole() {
        // 300 MHz single pole: rise 0.35/300 MHz = 1.167 ns (exactly 2.2 tau), f3db 300 MHz. A 10.0123 MHz square
        // sampled at 1.25 GSa/s (0.8 ns, slower than the rise) and folded into 2000 bins (50 ps).
        let (dt, t, fc) = (0.8e-9, 1.0 / 10.0123e6, 300e6);
        let v = rc_square(1_000_000, dt, t, fc, 0.37e-9);
        let Measurement { frequency_hz: f, response: r, .. } = measure(&v, dt, 10e6, 2000, || false).unwrap().unwrap();
        assert!((f - 10.0123e6).abs() < 10.0, "{}", f);
        let tau = 1.0 / (2.0 * std::f64::consts::PI * fc);
        assert!((r.rise / (tau * 9f64.ln()) - 1.0).abs() < 0.05, "rise {} vs {}", r.rise, tau * 9f64.ln());
        let f3 = r.f3db.unwrap();
        assert!((f3 / fc - 1.0).abs() < 0.08, "f3db {}", f3);
        assert!(r.overshoot < 1.0);
        assert!((r.levels.0).abs() < 0.01 && (r.levels.1 - 1.0).abs() < 0.01);
        // the response falls with frequency
        let at = |hz: f64| r.mag.iter().find(|p| p.0 >= hz).unwrap().1;
        assert!(at(100e6) > -1.0 && at(1e9) < -8.0);
    }

    #[test]
    fn measurement_matches_composed_step_response() {
        let (dt, period, corner) = (0.8e-9, 1.0 / 10.0123e6, 300e6);
        for n in [10_000, 1_000_000] {
            let v = rc_square(n, dt, period, corner, 0.37e-9);
            let alias = tone(&v, dt).unwrap();
            for hint in [0.0, 1.0 / dt - 10e6] {
                let frequency_hz = if hint > 0.0 { unalias(alias, 1.0 / dt, hint) } else { alias };
                assert_eq!(frequency_hz > 0.5 / dt, hint > 0.0);
                for bins in [4, 250, 2000, MAX_BINS] {
                    let expected = fold(&v, dt, 1.0 / frequency_hz, bins).and_then(|(picture, picture_step)| {
                        Some(Measurement {
                            frequency_hz,
                            picture_step,
                            response: step_response(&picture, picture_step)?,
                        })
                    });
                    if bins == MAX_BINS {
                        let response = &expected.as_ref().unwrap().response;
                        assert_eq!((response.edge.len(), response.mag.len()), (2500, 16385));
                    }
                    assert_eq!(measure(&v, dt, hint, bins, || false), Ok(expected), "{n} samples, hint {hint}, {bins}");
                }
            }
        }
        let short = [0.0; 10];
        assert_eq!(tone(&short, dt), None);
        assert_eq!(measure(&short, dt, 0.0, MAX_BINS, || false), Ok(None));
        assert_eq!(measure(&short, dt, 0.0, MAX_BINS, || true), Err(Cancelled));
        let mut checks = 0;
        assert_eq!(
            measure(&short, dt, 0.0, MAX_BINS + 1, || {
                checks += 1;
                false
            }),
            Ok(None)
        );
        assert_eq!(checks, 1);
    }

    #[test]
    fn measurement_checks_cancellation_in_each_stage() {
        let (dt, period, corner) = (0.8e-9, 1.0 / 10.0123e6, 300e6);
        let v = rc_square(10_000, dt, period, corner, 0.37e-9);
        let seed_batches = v.len().div_ceil(SAMPLE_BATCH);
        let seed_fft = (4 * v.len()).next_power_of_two();
        let peak_batches = (seed_fft / 2 - 4).div_ceil(SAMPLE_BATCH / 2);
        // Trimming less than one period (~125 samples) from each half leaves two batches.
        let fit_batches = (v.len() / 2).div_ceil(SAMPLE_BATCH);
        let stages = [
            ("before input", 1),
            ("seed mean batches", seed_batches),
            ("seed allocation", 1),
            ("seed window batches", seed_batches),
            ("before seed FFT", 1),
            ("after seed FFT", 1),
            ("seed peak batches", peak_batches),
            ("peak interpolation", 1),
            ("first fit, first half", fit_batches),
            ("first fit, second half", fit_batches),
            ("second fit, first half", fit_batches),
            ("second fit, second half", fit_batches),
            ("before folding", 1),
            ("fold sample batches", v.len().div_ceil(SAMPLE_BATCH)),
            ("fold bin interpolation", 1),
            ("before step preparation", 1),
            ("step FFT allocation", 1),
            ("before step FFT", 1),
            ("after step FFT", 1),
            ("before returning the step response", 1),
        ];
        let mut count = 0;
        assert!(measure(&v, dt, 0.0, MAX_BINS, || {
            count += 1;
            false
        })
        .unwrap()
        .is_some());
        assert_eq!(count, stages.iter().map(|(_, checks)| checks).sum::<usize>());

        // a cancel at every single checkpoint, not only at the end of each stage, stops right there
        let mut cancel_at = 0;
        for (stage, checks) in stages {
            for _ in 0..checks {
                cancel_at += 1;
                let mut count = 0;
                assert_eq!(
                    measure(&v, dt, 0.0, MAX_BINS, || {
                        count += 1;
                        count == cancel_at
                    }),
                    Err(Cancelled),
                    "{stage}"
                );
                assert_eq!(count, cancel_at, "{stage}");
            }
        }
    }

    /// The batched peak search is `max_by`'s: the last of equal maxima wins, also across a batch boundary.
    #[test]
    fn the_seed_peak_is_the_last_equal_maximum() {
        let none = &mut || Ok(());
        let reference =
            |m: usize, mag: &dyn Fn(usize) -> f64| (2..m / 2 - 1).max_by(|&a, &b| mag(a).total_cmp(&mag(b)));
        let ties = |i: usize| if i == 8 || i == 26 || i == 5000 { 1.0 } else { 0.0 };
        assert_eq!(peak_bin(16384, ties, none), Ok(5000));
        assert_eq!(peak_bin(256, ties, none), Ok(26));
        let flat = |_| 0.5;
        assert_eq!(peak_bin(16384, flat, none).ok(), reference(16384, &flat));
        let wavy = |i: usize| ((i as f64 * 0.37).sin() * 1e3).round();
        assert_eq!(peak_bin(65536, wavy, none).ok(), reference(65536, &wavy));
    }

    #[test]
    fn rejects_garbage() {
        assert!(tone(&[0.0; 10], 1e-9).is_none());
        assert!(fold(&[1.0; 10], 1e-9, 1e-6, 100).is_none());
        assert!(step_response(&[1.0; 100], 1e-9).is_none());
    }
}
