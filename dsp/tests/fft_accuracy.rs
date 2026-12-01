// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Closed-form boundary cases of the FFT paths: Nyquist, finite-window ENBW, gaps, the DC skirt.
use oos_dsp::{
    math::{self, Window},
    spectrum::{self, Detector, Settings},
};
use std::f64::consts::PI;

#[test]
fn nyquist_is_one_volt_rms_in_math_and_analyser() {
    let v: Vec<f32> = (0..1024).map(|i| if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
    for window in [Window::Rect, Window::Hann, Window::Hamming, Window::Blackman, Window::Flattop] {
        let (_, rms) = math::spectrum(&v, 1.0 / 1024.0, window);
        assert!((rms[512] - 1.0).abs() < 1e-12);
        let s = Settings { window, rbw: 0.001, points: 513, detector: Detector::Sample, ..Default::default() };
        let sp = spectrum::analyze(&v, 1.0 / 1024.0, &s, &mut None);
        assert!(sp.dbv[512].abs() < 1e-6, "{window:?}: {}", sp.dbv[512]);
    }
}

#[test]
fn finite_hann_at_sixteen_samples_has_enbw_of_one_point_six_bins() {
    let s = Settings { window: Window::Hann, rbw: 0.001, ..Default::default() };
    let mut state = None;
    for _ in 0..2 {
        // also use the cached weights
        let sp = spectrum::analyze(&[0.0; 16], 1.0 / 16.0, &s, &mut state);
        assert!((sp.rbw - 1.6).abs() < 1e-12, "{}", sp.rbw);
    }
}

#[test]
fn a_gap_is_rejected_instead_of_shifting_a_line() {
    let mut v: Vec<f32> = (0..1024).map(|i| (2.0 * PI * 100.0 * i as f64 / 1024.0).sin() as f32).collect();
    let (_, rms) = math::spectrum(&v, 1.0 / 1024.0, Window::Rect);
    assert!((rms[100] - 0.5f64.sqrt()).abs() < 1e-7);
    let mut state = None;
    let s = Settings::default();
    spectrum::analyze(&v, 1.0 / 1024.0, &s, &mut state);
    for missing in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        v[100] = missing;
        assert!(math::spectrum(&v, 1.0 / 1024.0, Window::Rect).1.is_empty());
        assert!(spectrum::analyze(&v, 1.0 / 1024.0, &s, &mut state).dbv.is_empty());
        assert!(state.is_none());
        assert!(spectrum::distortion(&v, 1.0 / 1024.0, Some(100.0), 4).is_none());
    }
}

#[test]
fn padding_at_the_ends_is_left_out_and_keeps_the_line() {
    let line: Vec<f32> = (0..1024).map(|i| (2.0 * PI * 100.0 * i as f64 / 1024.0).sin() as f32).collect();
    let mut padded = vec![f32::NAN; 40];
    padded.extend(&line);
    padded.extend([f32::NAN; 24]);
    assert_eq!(math::finite_span(&padded), Some(&line[..]));
    assert_eq!(math::spectrum(&padded, 1.0 / 1024.0, Window::Rect), math::spectrum(&line, 1.0 / 1024.0, Window::Rect));
    let s = Settings::default();
    let (mut a, mut b) = (None, None);
    let want = spectrum::analyze(&line, 1.0 / 1024.0, &s, &mut a);
    assert_eq!(spectrum::analyze(&padded, 1.0 / 1024.0, &s, &mut b).dbv, want.dbv);
    assert!(b.is_some(), "padding is no gap: the averaging goes on");
    let d = spectrum::distortion(&padded, 1.0 / 1024.0, Some(100.0), 4).unwrap();
    assert_eq!(d.f1, spectrum::distortion(&line, 1.0 / 1024.0, Some(100.0), 4).unwrap().f1);
    assert_eq!(math::finite_span(&[f32::NAN; 8]), Some(&[][..]));
    assert_eq!(math::finite_span(&[1.0, f32::NAN, 1.0]), None);
}

#[test]
fn distortion_counts_a_nyquist_harmonic_once() {
    let v: Vec<f32> =
        (0..4096).map(|i| ((2.0 * PI * i as f64 / 8.0).sin() + if i % 2 == 0 { 0.1 } else { -0.1 }) as f32).collect();
    let d = spectrum::distortion(&v, 1.0 / 4096.0, Some(512.0), 4).unwrap();
    assert!((d.thd_db - 10.0 * (0.01f64 / 0.5).log10()).abs() < 0.001, "{}", d.thd_db);
}

#[test]
fn dc_skirt_is_the_window_response_and_is_not_a_line() {
    let s =
        Settings { window: Window::Hann, rbw: 0.001, points: 129, detector: Detector::Sample, ..Default::default() };
    let sp = spectrum::analyze(&[2.0; 16], 1.0 / 16.0, &s, &mut None);
    let ws: f64 = (0..16).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / 15.0).cos()).sum();
    for j in 0..=8 {
        let (re, im) = (0..16).fold((0.0, 0.0), |(re, im), i| {
            let w = 0.5 - 0.5 * (2.0 * PI * i as f64 / 15.0).cos();
            let phase = 2.0 * PI * j as f64 * i as f64 / 128.0;
            (re + w * phase.cos(), im - w * phase.sin())
        });
        let want = 4.0 * (re * re + im * im) / (ws * ws) * if j == 0 { 1.0 } else { 2.0 };
        assert!((sp.power(2 * j) - want).abs() < 2e-6);
    }
    assert!(sp.lines.is_empty());
}
