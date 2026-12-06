// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use crate::wave::SampleKind;

fn sine(n: usize, hz: f64) -> Vec<f32> {
    (0..n).map(|i| (std::f64::consts::TAU * hz * i as f64 / 4096.0).sin() as f32).collect()
}

#[test]
fn extrema_cannot_turn_a_128_hz_signal_into_a_64_hz_spectrum() {
    let mut ui = crate::ui::testkit::demo_ui();
    ui.m.spec_harm = 0;
    ui.m.spec_win = oos_dsp::math::Window::Rect;
    let raw = sine(4096, 128.0);
    let mut rec = Ui::blank_record();
    rec.ch[0] = raw
        .chunks(64)
        .flat_map(|v| {
            [v.iter().copied().fold(f32::INFINITY, f32::min), v.iter().copied().fold(f32::NEG_INFINITY, f32::max)]
        })
        .collect();
    rec.dt = 32.0 / 4096.0;
    rec.pairs = true;
    rec.input = SampleKind::Envelope;
    let (df, wrong) = oos_dsp::math::spectrum(&rec.ch[0], rec.dt, oos_dsp::math::Window::Rect);
    let k = (0..wrong.len()).max_by(|&a, &b| wrong[a].total_cmp(&wrong[b])).unwrap();
    assert_eq!(k as f64 * df, 64.0, "extrema read as samples halve the line: information is lost");
    ui.spectrum_update(&rec, true);
    assert!(ui.azr.spec.is_none() && ui.azr.peaks.is_empty());
    assert_eq!(ui.azr.spec_reason, SampleKind::Envelope.timing_problem());

    ui.refs[0] = Some(ui.ref_of_channel(&rec, 0, rec.ch[0].clone(), rec.dt));
    ui.m.spec_src = WaveId::Ref(0);
    ui.spectrum_update(&Ui::blank_record(), true);
    assert!(ui.azr.spec_reason.is_some(), "capturing a reference must not erase provenance");
    ui.m.spec_src = WaveId::Ch(0);

    // Screen extrema are safe when the same capture's native samples are available.
    rec.input = SampleKind::Raw;
    rec.raw = Some(crate::wave::Raw {
        frame: Arc::new(crate::board::Frame {
            ch: [raw, Vec::new(), Vec::new(), Vec::new()],
            dt: 1.0 / 4096.0,
            ..Default::default()
        }),
        i0: 0,
        i1: 4096,
        t0: 0.0,
        conditioned: true,
    });
    ui.spectrum_update(&rec, true);
    let sp = ui.azr.spec.as_ref().unwrap();
    assert!(sp.lines.iter().any(|line| (line.f - 128.0).abs() < 0.1), "{:?}", sp.lines);
    let expected = sp.clone();
    rec.pairs = false;
    ui.spectrum_update(&rec, true);
    assert_eq!(ui.azr.spec.as_ref().unwrap(), &expected, "equivalent native inputs give the same spectrum");

    rec.peak = true;
    ui.spectrum_update(&rec, true);
    assert!(ui.azr.spec.is_none() && ui.azr.spec_avg.is_none() && ui.azr.dist.is_none());
    assert_eq!(ui.azr.spec_reason, SampleKind::Peak.timing_problem());
}

#[test]
fn hires_provenance_survives_a_mode_change_and_history() {
    let mut ui = crate::ui::testkit::demo_ui();
    let mut rec = Ui::blank_record();
    rec.ch[0] = sine(128, 8.0);
    rec.dt = 1.0 / 128.0;
    rec.input = SampleKind::HiRes;
    rec.raw = Some(crate::wave::Raw {
        frame: Arc::new(crate::board::Frame {
            ch: [sine(4096, 128.0), Vec::new(), Vec::new(), Vec::new()],
            dt: 1.0 / 4096.0,
            ..Default::default()
        }),
        i0: 0,
        i1: 4096,
        t0: 0.0,
        conditioned: true,
    });
    for mode in [AcqMode::HiRes, AcqMode::Normal] {
        ui.m.acq = mode;
        let s = ui.wave_samples(&rec, WaveId::Ch(0)).unwrap();
        assert_eq!((s.input, s.dt, s.v.len()), (SampleKind::HiRes, rec.dt, 128));
        ui.m.meas_full_record = true;
        let (samples, _, dt) = ui.measurement_channel_samples(&rec, 0).unwrap();
        assert_eq!((samples, dt), (rec.ch[0].as_slice(), rec.dt));
        rec.pairs = true; // HiRes has averaged these, even if the native frame held pairs.
        assert!(!ui.measurement_on_pairs(&rec, 0));
        rec.pairs = false;
    }
    rec.input = SampleKind::Raw;
    ui.m.acq = AcqMode::HiRes;
    let (samples, _, dt) = ui.measurement_channel_samples(&rec, 0).unwrap();
    assert_eq!((samples.len(), dt), (4096, 1.0 / 4096.0), "the current mode cannot average an older raw record");
    Arc::make_mut(&mut rec.raw.as_mut().unwrap().frame).envelope = true;
    rec.input = SampleKind::Envelope;
    rec.pairs = true;
    assert!(ui.measurement_on_pairs(&rec, 0), "the current mode cannot erase an older envelope");
    rec.input = SampleKind::HiRes;
    rec.raw = None;
    assert_eq!(ui.wave_samples(&rec, WaveId::Ch(0)).unwrap().input, SampleKind::HiRes);
    rec.input = SampleKind::Envelope;
    ui.spectrum_update(&rec, false);
    assert!(ui.azr.spec_reason.is_some(), "history must retain an envelope's provenance without raw metadata");
}

#[test]
fn imported_envelope_rails_remain_unavailable_to_fft() {
    let mut ui = crate::ui::testkit::demo_ui();
    ui.commit_waveform_traces(
        vec![crate::store::WaveTrace { envelope: true, t0: 0.0, dt: 1e-3, v: vec![1.0; 128], label: "min".into() }],
        "envelope",
        false,
    )
    .unwrap();
    ui.m.spec_src = WaveId::Ref(0);
    ui.spectrum_update(&Ui::blank_record(), true);
    assert_eq!(ui.azr.spec_reason, SampleKind::Envelope.timing_problem());
}

#[test]
fn padding_at_the_record_ends_is_no_gap_but_a_hole_inside_is() {
    let mut ui = crate::ui::testkit::demo_ui();
    ui.m.spec_harm = 0;
    let mut rec = Ui::blank_record();
    rec.ch[0] = sine(4096, 128.0);
    rec.dt = 1.0 / 4096.0;
    rec.ch[0][..100].fill(f32::NAN);
    rec.ch[0][4000..].fill(f32::NAN);
    ui.spectrum_update(&rec, true);
    assert_eq!(ui.azr.spec_reason, None);
    let sp = ui.azr.spec.as_ref().expect("a spectrum of the samples between the padding");
    assert!(sp.lines.iter().any(|line| (line.f - 128.0).abs() < 0.5), "{:?}", sp.lines);
    rec.ch[0][2000] = f32::NAN;
    ui.spectrum_update(&rec, true);
    assert_eq!(ui.azr.spec_reason, Some("FFT needs a record without missing samples"));
    assert!(ui.azr.spec.is_none());
}

#[test]
fn the_peak_rows_start_afresh_after_the_spectrum_was_left() {
    let mut ui = crate::ui::testkit::demo_ui();
    ui.m.view = AView::Spectrum;
    let mut rec = Ui::blank_record();
    rec.ch[0] = sine(4096, 128.0);
    rec.dt = 1.0 / 4096.0;
    ui.spectrum_update(&rec, false);
    assert!(ui.azr.peak_rows.rows().count() > 0, "a new view lists its lines at once");
    ui.m.view = AView::Scope;
    ui.m.pane = crate::ui::tables::PANE_EVENTS;
    ui.analyzer_update();
    assert_eq!(ui.azr.peak_rows.rows().count(), 0, "rows of a spectrum no longer shown are not kept for its return");
}
