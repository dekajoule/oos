// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Tests of a view read again in STOP (`Ui::stop_replay`) after the acquisition mode changed: the view is of the held
//! acquisition and is drawn by the rules of the mode it was taken in (docs/fork/stop-exact.md).

use super::*;

/// How the thread read a frame: its sample interval (of the pairs for an envelope), whether it is an envelope (the
/// live compression's min/max pairs) and whether the acquisition behind it ran at the full rate.
#[derive(Clone, Copy)]
struct Read {
    dt: f64,
    envelope: bool,
    full_rate: bool,
}

/// A plain read below the full rate, `dt` a sample.
fn plain(dt: f64) -> Read {
    Read { dt, envelope: false, full_rate: false }
}

/// The record of the RUN and the record shown for a view of a deep record read again in STOP: taken in `taken` and
/// read as `run`, the mode switched to `now` in STOP (and `also` changed there), then zoomed in once, so the thread
/// reads the view again as `view`.
fn view_after_change(taken: AcqMode, now: AcqMode, also: fn(&mut Model), run: Read, view: Read) -> (Record, Record) {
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
    let frame = |seq: u64, r: Read, n: usize| crate::board::Frame {
        seq,
        dt: r.dt,
        pre: n / 2,
        ch: [alternating(n), Vec::new(), Vec::new(), Vec::new()],
        envelope: r.envelope,
        full_rate: r.full_rate,
        acq: (1.0 / r.dt, 10 * n),
        ..Default::default()
    };
    let n = (2.0 * ui.m.time_per_div() as f64 * HDIV as f64 / run.dt) as usize;
    shared.lock().unwrap().queue.push_back(frame(1, run, n));
    ui.step(0.05);
    let first = ui.last[0].clone().expect("the RUN record");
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
    also(&mut ui.m);
    ui.step(0.05);
    ui.adjust(Item::HScale, -1);
    ui.step(0.05);
    assert!(shared.lock().unwrap().stop_view.is_some(), "{taken:?} -> {now:?}: the UI asks for the view read again");
    let m = (ui.m.time_per_div() as f64 * HDIV as f64 / view.dt) as usize;
    let kept = crate::board::Frame { fixed_ti: Some((m / 2) as f64), ..frame(2, view, m) };
    assert!(shared.lock().unwrap().keep_replay(kept));
    ui.step(0.05);
    ui.step(0.05);
    crate::deepmeas::force(None);
    let rec = ui.last[0].clone().expect("a record in STOP");
    assert_eq!(rec.raw.as_ref().map(|r| r.frame.seq), Some(2), "{taken:?} -> {now:?}: the view read again is shown");
    (first, rec)
}

/// `view_after_change` with nothing changed in STOP but the mode.
fn view_after_switch_of(taken: AcqMode, now: AcqMode, run: Read, view: Read) -> (Record, Record) {
    view_after_change(taken, now, |_| (), run, view)
}

/// The record shown for a view read again in STOP of a plain read below the full rate, `dt` a sample, taken in `taken`
/// and read again in `now`.
fn view_after_switch(taken: AcqMode, now: AcqMode, dt: f64) -> Record {
    let (first, rec) = view_after_switch_of(taken, now, plain(dt), plain(dt));
    let want = (taken == AcqMode::Peak, taken == AcqMode::Average);
    assert_eq!((first.peak, first.point_sampled), want, "{taken:?}: the RUN record");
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

// Break it catches: the Peak flag of an envelope record of the STOP taken for the acquisition behind it, so a view
// of a Peak acquisition at the full rate read again raw is drawn as pairs of plain samples; or the full rate judged by
// the channel set now instead of the acquisition's.
#[test]
fn a_stop_view_of_a_full_rate_peak_acquisition_holds_plain_samples() {
    // the live compression's pairs of a full-rate acquisition count as Peak (`frame_peak`), its samples do not
    let run = Read { dt: 4e-9, envelope: true, full_rate: true };
    let view = Read { dt: 0.4e-9, envelope: false, full_rate: true };
    let (first, rec) = view_after_switch_of(AcqMode::Peak, AcqMode::Peak, run, view);
    assert!(first.peak, "the envelope record of the RUN counts as Peak");
    assert!(!rec.peak, "a full-rate Peak acquisition read again raw holds plain samples");
    // below the full rate the same envelope record keeps its Peak pairs in the view read again (4 ns a sample: under
    // two samples a point at 500 ns/div, so pairs only as Peak)
    let run = Read { full_rate: false, ..run };
    let (_, rec) = view_after_switch_of(AcqMode::Peak, AcqMode::Normal, run, plain(4e-9));
    assert!(rec.peak && rec.pairs, "a Peak acquisition below the full rate in Normal: peak {}", rec.peak);
    // a Peak acquisition of one channel at the full rate of four: below its own full rate, so pairs also after the
    // other channels are switched on in STOP (they wait for RUN)
    let mut four = Model::default();
    four.ch.iter_mut().for_each(|c| c.on = true);
    let mut one = four.clone();
    one.ch.iter_mut().skip(1).for_each(|c| c.on = false);
    assert!(four.max_srate() < one.max_srate() * 0.999, "four channels have a lower full rate than one");
    let (dt, all_on) = (1.0 / four.max_srate(), |m: &mut Model| m.ch.iter_mut().for_each(|c| c.on = true));
    let (first, rec) = view_after_change(AcqMode::Peak, AcqMode::Peak, all_on, plain(dt), plain(dt));
    assert!(first.peak, "the RUN record of one channel below its full rate is Peak");
    assert!(rec.peak && rec.pairs, "the channels switched on in STOP took the Peak pairs: peak {}", rec.peak);
}

// Break it catches: an envelope record of the STOP taken in Average (not point-sampled: its pairs stay pairs) read as
// proof that the acquisition was not taken in Average, so a view of it read again raw lost its point samples with the
// mode unchanged; the record does not tell, and the mode now decides, as before.
#[test]
fn a_stop_view_of_an_envelope_record_takes_the_points_of_the_mode_now() {
    let run = Read { dt: 4e-9, envelope: true, full_rate: false };
    let (first, rec) = view_after_switch_of(AcqMode::Average, AcqMode::Average, run, plain(0.4e-9));
    assert!(!first.point_sampled, "the envelope record of the RUN keeps its pairs");
    assert!(rec.point_sampled && !rec.pairs, "Average envelope capture in Average: points {}", rec.point_sampled);
    let (_, rec) = view_after_switch_of(AcqMode::Average, AcqMode::Normal, run, plain(0.4e-9));
    assert!(!rec.point_sampled && rec.pairs, "Average envelope capture in Normal: points {}", rec.point_sampled);
}
