// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Tests of a view read again in STOP (`Ui::stop_replay`) after the acquisition mode changed: the view is of the held
//! acquisition and is drawn by the rules of the mode it was taken in (docs/fork/stop-exact.md).

use super::*;

/// The record shown for a view of a deep record read again in STOP: taken in `taken` at a sample interval of `dt`,
/// the mode switched to `now` in STOP, then zoomed in once, so the thread reads the view again.
fn view_after_switch(taken: AcqMode, now: AcqMode, dt: f64) -> Record {
    crate::deepmeas::force(Some(false));
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.tscale = tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-9).unwrap();
    (ui.m.trig_level, ui.m.ch[0].offset, ui.m.acq) = (0.0, 0.0, taken);
    for c in 1..NCH {
        ui.m.ch[c].on = false;
    }
    // minimum and maximum in turn, as a Peak detect frame holds them; a record ten times as deep as the frame, so the
    // record of the STOP does not hold the whole acquisition and its views are read again
    let alternating = |n: usize| -> Vec<f32> { (0..n).map(|i| if i % 2 == 0 { -1.0 } else { 1.0 }).collect() };
    let n = (2.0 * ui.m.time_per_div() as f64 * HDIV as f64 / dt) as usize;
    let deep = (1.0 / dt, 10 * n);
    let ch = [alternating(n), Vec::new(), Vec::new(), Vec::new()];
    let run = crate::board::Frame { seq: 1, dt, pre: n / 2, ch, acq: deep, ..Default::default() };
    shared.lock().unwrap().queue.push_back(run);
    ui.step(0.05);
    let first = ui.last[0].as_ref().expect("the RUN record");
    let peak = taken == AcqMode::Peak;
    assert_eq!((first.peak, first.point_sampled), (peak, taken == AcqMode::Average), "{taken:?}: the RUN record");
    ui.m.run = RunState::Stop;
    ui.step(0.05);
    {
        let mut g = shared.lock().unwrap();
        g.final_ack = g.final_req;
    }
    ui.step(0.05);
    ui.step(0.05);
    // the mode changed in STOP: it waits for RUN, the held acquisition stays the one read again
    ui.m.acq = now;
    ui.step(0.05);
    ui.adjust(Item::HScale, -1);
    ui.step(0.05);
    assert!(shared.lock().unwrap().stop_view.is_some(), "{taken:?} -> {now:?}: the UI asks for the view read again");
    let m = n / 2;
    let ch = [alternating(m), Vec::new(), Vec::new(), Vec::new()];
    let fixed_ti = Some((m / 2) as f64);
    let view = crate::board::Frame { seq: 2, dt, pre: m / 2, fixed_ti, ch, acq: deep, ..Default::default() };
    assert!(shared.lock().unwrap().keep_replay(view));
    ui.step(0.05);
    ui.step(0.05);
    crate::deepmeas::force(None);
    let rec = ui.last[0].clone().expect("a record in STOP");
    assert_eq!(rec.raw.as_ref().map(|r| r.frame.seq), Some(2), "{taken:?} -> {now:?}: the view read again is shown");
    rec
}

// Break it catches: a view of a Peak capture read again in STOP after a switch to Normal drawn by the Normal rules,
// interpolated between the minima and maxima of fewer than two samples a point (a band becomes a zig-zag, a spike
// between two points is lost); a Normal capture read again after a switch to Peak drawn as pairs it does not hold.
#[test]
fn a_stop_view_read_again_keeps_the_pairs_of_the_mode_it_was_taken_in() {
    // 4 ns a sample at 500 ns/div: under two samples a point, so only a Peak frame is drawn as pairs
    let dt = 4e-9;
    let rec = view_after_switch(AcqMode::Peak, AcqMode::Normal, dt);
    assert!(rec.peak && rec.pairs, "Peak capture in Normal: peak {}, pairs {}", rec.peak, rec.pairs);
    assert_eq!(rec.input, crate::wave::SampleKind::Peak);
    let rec = view_after_switch(AcqMode::Normal, AcqMode::Peak, dt);
    assert!(!rec.peak && !rec.pairs, "Normal capture in Peak: peak {}, pairs {}", rec.peak, rec.pairs);
    assert_eq!(rec.input, crate::wave::SampleKind::Raw);
}

// Break it catches: a view of an Average capture read again in STOP after a switch to Normal drawn as min/max pairs
// (a band as wide as the noise) instead of its point samples; a Normal capture read again after a switch to Average
// point-sampled.
#[test]
fn a_stop_view_read_again_keeps_the_points_of_the_mode_it_was_taken_in() {
    // 0.4 ns a sample at 500 ns/div: several samples a point, pairs unless point-sampled
    let dt = 0.4e-9;
    let rec = view_after_switch(AcqMode::Average, AcqMode::Normal, dt);
    assert!(rec.point_sampled && !rec.pairs, "Average capture in Normal: points {}", rec.point_sampled);
    let rec = view_after_switch(AcqMode::Normal, AcqMode::Average, dt);
    assert!(!rec.point_sampled && rec.pairs, "Normal capture in Average: points {}", rec.point_sampled);
}
