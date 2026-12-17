// SPDX-License-Identifier: GPL-2.0-or-later
//! The Track cursor on a record of minimum and maximum points in turn reads the line between them.

use super::super::*;
use crate::board::Frame;
use std::sync::Arc;

const RAMP_PER_POINT: f32 = 0.01;
const HALF_SPAN: f32 = 0.1;

fn ramp(i: usize) -> f32 {
    i as f32 * RAMP_PER_POINT
}

fn pair_ui(pairs: bool, peak: bool) -> Ui {
    let mut ui = crate::ui::testkit::demo_ui();
    let mut record = Ui::blank_record();
    record.dt = 1e-9;
    record.t0 = 0.0;
    record.pairs = pairs;
    record.peak = peak;
    record.ch[0] = (0..200).map(|i| ramp(i) + if i % 2 == 0 { -HALF_SPAN } else { HALF_SPAN }).collect();
    ui.last[0] = Some(record);
    ui.m.ch[0].on = true;
    ui
}

#[test]
fn track_cursor_reads_the_pair_mean_of_a_rising_ramp() {
    let ui = pair_ui(true, false);
    let mut previous = f32::NEG_INFINITY;
    for k in 0..190 {
        let t = k as f64 * 1e-9;
        let v = ui.wave_at_source(WaveId::Ch(0), t).expect("inside the record");
        let line = ramp(k);
        assert!((v - line).abs() <= HALF_SPAN, "point {k}: {v} is not within the pair span of {line}");
        assert!(v >= previous, "point {k}: {v} fell below {previous}");
        previous = v;
    }
}

// Break it catches: the line read a point or more off in time (a shift of the time origin or of the step), which the
// span check above lets through as long as it stays within the half span.
#[test]
fn track_cursor_reads_the_pair_mean_at_its_own_time() {
    let ui = pair_ui(true, false);
    for k in 0..190 {
        for half in [0.0, 0.5] {
            let v = ui.wave_at_source(WaveId::Ch(0), (k as f64 + half) * 1e-9).expect("inside the record");
            // the mean of point k and its neighbour: ramp(k) + RAMP_PER_POINT / 2, half a point later half a step more
            let line = ramp(k) + RAMP_PER_POINT * (0.5 + half as f32);
            assert!((v - line).abs() < 1e-4, "point {k} + {half}: {v}, the line is {line}");
        }
    }
}

// Break it catches: a Peak record without the acquisition's samples (`peak` without `pairs`) read point by point.
#[test]
fn track_cursor_reads_the_pair_mean_of_a_peak_record_without_its_frame() {
    let ui = pair_ui(false, true);
    let v = ui.wave_at_source(WaveId::Ch(0), 100e-9).expect("inside the record");
    assert!((v - (ramp(100) + RAMP_PER_POINT / 2.0)).abs() < 1e-4, "{v} is not the pair mean");
}

#[test]
fn track_cursor_on_a_plain_record_still_interpolates_between_points() {
    let ui = pair_ui(false, false);
    assert_eq!(ui.wave_at_source(WaveId::Ch(0), 0.5e-9).map(|v| (v * 1e4).round()), Some(50.0));
}

/// Samples rising by 1e-4 V each, the odd ones 0.5 V above: minimum and maximum in turn.
fn native(k: usize) -> f32 {
    k as f32 * 1e-4 + if k % 2 == 1 { 0.5 } else { 0.0 }
}

/// A live record at 1 us/div made by `to_record` from a frame of `native` samples `dt` apart, taken in `acq`; the
/// record keeps the frame (`Record::raw`), which is what the cursor reads.
fn live_ui(acq: AcqMode, dt: f64) -> Ui {
    let mut m = Model { acq, trig_level: 5.0, ..Model::default() };
    m.tscale = tscales().iter().position(|&x| (x as f64 - 1e-6).abs() < 1e-9).unwrap();
    m.ch[0].on = true;
    let n = 8000;
    let f = Arc::new(Frame {
        seq: 1,
        dt,
        pre: n / 2,
        ch: [(0..n).map(native).collect(), vec![], vec![], vec![]],
        ..Frame::default()
    });
    let window = m.time_per_div() as f64 * HDIV as f64;
    let mut ui = crate::ui::testkit::demo_ui();
    ui.last[0] = Some(crate::wave::to_record(&f, &m, 3600, window, -window / 2.0));
    ui.m.ch[0].on = true;
    ui
}

/// The value the cursor reads at native samples `ks`, with the time origin of the samples it reads; asserts that
/// those are the frame's own samples.
fn read_native(ui: &Ui, ks: std::ops::Range<usize>) -> Vec<(usize, f32)> {
    let r = ui.last[0].as_ref().unwrap();
    let raw = r.raw.as_ref().expect("the record keeps its frame");
    let (w, dt, t0) = ui.deskew_samples(WaveId::Ch(0)).unwrap();
    assert!(std::ptr::eq(w.as_ptr(), raw.frame.ch[0].as_ptr()), "the cursor reads the frame's own samples");
    ks.map(|k| (k, ui.wave_at_source(WaveId::Ch(0), t0 + k as f64 * dt).expect("inside the frame"))).collect()
}

// Break it catches: live Peak detect below the full rate, where the cursor reads the acquisition's own samples, read
// point by point, so the readout jumps between minimum and maximum.
#[test]
fn track_cursor_reads_the_pair_mean_of_a_live_peak_frame() {
    let ui = live_ui(AcqMode::Peak, 1.6e-9);
    let r = ui.last[0].as_ref().unwrap();
    assert!(r.peak && r.raw.as_ref().is_some_and(|raw| !raw.frame.envelope), "a Peak record with its frame");
    for (k, v) in read_native(&ui, 3000..3100) {
        let line = k as f32 * 1e-4 + 0.25005;
        assert!((v - line).abs() < 2e-5, "sample {k}: {v}, the pair mean is {line}");
    }
}

// Break it catches: the samples of a Normal record read in pairs because its screen record is made of min/max pairs
// (two or more samples a point), which halves the time resolution of the readout.
#[test]
fn track_cursor_reads_the_samples_of_a_dense_normal_frame_as_they_are() {
    let ui = live_ui(AcqMode::Normal, 0.8e-9);
    let r = ui.last[0].as_ref().unwrap();
    assert!(r.pairs && !r.peak, "a dense Normal record: min/max pairs on screen, plain samples behind them");
    for (k, v) in read_native(&ui, 3000..3100) {
        assert!((v - native(k)).abs() < 2e-5, "sample {k}: {v}, the sample is {}", native(k));
    }
}
