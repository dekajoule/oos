// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The tests of the edge refinement on a frame read at the full rate (`Frame::full_rate`, `wave::trig_near_only`):
//! the fast path from the volts and from the read-out words, and the record path, run on the host.

use super::super::tests::{frames_of, model};
use super::super::*;

/// The trigger of one frame of `sig` on CH1 (100,000 samples at 1.25 GSa/s, the hardware point at 50,000) on the fast
/// path, drawn from its volts and from its read-out words (which agree): triggered, picture, edge classes and
/// distances (`Stats`). `full` false: the same frame with `Frame::full_rate` cleared (volts only).
fn drawn(m: &Model, sig: &dyn Fn(usize, usize, usize) -> f64, full: bool) -> (bool, Phosphor, [u64; 4], (f64, f64)) {
    let (w, h) = (970, 448);
    let (bytes, fb, s, p) = frames_of(1, 100_000, 1, sig);
    let mut f = crate::board::dho::hw::decode(&bytes, &s, &p, 0);
    assert!(f.full_rate && f.pre == 50_000);
    let (mut a, mut st) = (Phosphor::new(w, h), ([0u64; 4], (0.0, 0.0)));
    if !full {
        f.full_rate = false;
        let t = draw_frame(&mut a, m, &f, Some(Stats { edges: &mut st.0, off: &mut st.1 }));
        return (t, a, st.0, st.1);
    }
    let t = draw_frame(&mut a, m, &f, Some(Stats { edges: &mut st.0, off: &mut st.1 }));
    let (mut b, mut sb) = (Phosphor::new(w, h), ([0u64; 4], (0.0, 0.0)));
    let mut g = Frame::default();
    let lay = crate::board::dho::hw::codes_into(&bytes[..fb], &s, &p, 0, &mut g).expect("raw frame");
    assert!(g.full_rate);
    let tb = draw_frame_codes(&mut b, m, &g, &bytes[..fb], &lay, Some(Stats { edges: &mut sb.0, off: &mut sb.1 }));
    assert!(tb == Some(t) && a.map[0] == b.map[0] && st == sb, "the codes path differs or refused");
    (t, a, st.0, st.1)
}

/// A ripple of 0.3 V on -0.5 V, and a step to +1 V at sample 70,000: the level 0 is crossed 20,000 samples (1.6 div)
/// from the hardware point at 50,000 only.
fn far_step(_k: usize, _c: usize, i: usize) -> f64 {
    if i < 70_000 {
        0.3 * ((i as f64 - 50_000.0) / 2000.0 * std::f64::consts::TAU).sin() - 0.5
    } else {
        1.0
    }
}

// Break it catches: an edge trigger on a frame read at the full rate moved to a crossing far from the hardware point
// (or its read-out words decoded for the wide search), on the fast path or the record path; a frame without the flag,
// or another trigger type, no longer searching up to half a screen; a slow edge whose comparators fired some hundred
// samples before its crossing, within the near window, lost; a frame of the other slope (#581) drawn.
#[test]
fn an_edge_trigger_read_at_the_full_rate_stays_near_the_hardware_point() {
    let mut m = model(1e-5, false, false);
    m.trig_mode = TrigMode::Normal;
    let step = far_step;
    let at_pre = drawn(&Model { trig_level: 5.0, ..m.clone() }, &step, true).1;
    let wide = WIDE.with(|n| n.get());
    let (t, ph, edges, _) = drawn(&m, &step, true);
    assert!(t && edges == [0, 0, 0, 1] && ph.map[0] == at_pre.map[0], "full rate: {edges:?}");
    assert_eq!(WIDE.with(|n| n.get()), wide, "the codes path decoded more than the near window");
    // Normal: the frame was triggered at the hardware point; Auto: it may come from the timeout
    let auto = Model { trig_mode: TrigMode::Auto, ..m.clone() };
    let (t, ph, edges, _) = drawn(&auto, &step, true);
    assert!(!t && edges == [0, 0, 0, 1] && ph.map[0] == at_pre.map[0], "Auto: {edges:?}");
    // the window is 16 columns of 128 samples plus 64 on each side here; 80 samples where a column holds one
    assert_eq!(oos_dsp::edges::near::near_span(128), 2112);
    assert_eq!(oos_dsp::edges::near::near_span(1), 80);
    let window = m.time_per_div() as f64 * HDIV as f64;
    let (bytes, _, s, p) = frames_of(1, 100_000, 1, &step);
    let mut f = crate::board::dho::hw::decode(&bytes, &s, &p, 0);
    assert_eq!(crate::wave::trigger_point(&f, &m, 3600, window, -window / 2.0), Some(50_000.0), "record path");
    assert_eq!(crate::wave::trigger_point(&f, &auto, 3600, window, -window / 2.0), None, "record path, Auto");
    // without the flag (a decimated read): the step is the edge, on both paths
    let (t, _, edges, off) = drawn(&m, &step, false);
    assert!(t && edges == [0, 0, 1, 0] && (off.1 - 20_000.0).abs() < 100.0, "{edges:?} {off:?}");
    f.full_rate = false;
    let rec = crate::wave::trigger_point(&f, &m, 3600, window, -window / 2.0);
    assert!(rec.is_some_and(|r| (r - 70_000.0).abs() < 100.0), "record path {rec:?}");
    // another trigger type fires at the end of its condition, which may lie far from the edge: still up to half a
    // screen
    let pulse = Model { trig_type: TrigType::Pulse, ..m.clone() };
    let (_, _, edges, off) = drawn(&pulse, &step, true);
    assert!(edges == [0, 0, 1, 0] && (off.1 - 20_000.0).abs() < 100.0, "pulse: {edges:?} {off:?}");
    // a slow noisy sine (8,000 samples a period, 0.8 V): the comparators armed 490 samples before the crossing, which
    // lies 300 samples after the hardware point, inside the near window: found as before
    let slow = |_k: usize, _c: usize, i: usize| {
        let noise = 0.04 * (((i * 7919) % 13) as f64 / 6.0 - 1.0);
        0.8 * ((i as f64 - 50_300.0) / 8000.0 * std::f64::consts::TAU).sin() + noise
    };
    let (t, ph, edges, off) = drawn(&m, &slow, true);
    assert!(t && edges == [0, 0, 1, 0] && (off.1 - 300.0).abs() < 40.0, "slow: {edges:?} {off:?}");
    assert!(ph.map[0] != drawn(&Model { trig_level: 5.0, ..m.clone() }, &slow, true).1.map[0]);
    let (_, _, e2, off2) = drawn(&m, &slow, false);
    assert!(e2 == edges && (off2.1 - off.1).abs() < 1e-6, "the flag moved a near edge: {e2:?} {off2:?}");
    let (bytes, _, s, p) = frames_of(1, 100_000, 1, &slow);
    let rec =
        crate::wave::trigger_point(&crate::board::dho::hw::decode(&bytes, &s, &p, 0), &m, 3600, window, -window / 2.0);
    assert!(rec.is_some_and(|r| (r - 50_300.0).abs() < 40.0), "record path, slow edge: {rec:?}");
    // falling through the level at the hardware point only, no rising edge within half a screen (#581): not drawn
    let other =
        |_k: usize, _c: usize, i: usize| -0.6 * ((i as f64 - 50_000.0) / 100_000.0 * std::f64::consts::PI).sin();
    let (t, ph, _, _) = drawn(&m, &other, true);
    assert!(!t && ph.map[0].iter().all(|&x| x == 0), "the other slope drawn");
}

/// The frame of `sig` on CH1 that `drawn` reads (100,000 samples at 1.25 GSa/s), read with the FPGA compression `k`:
/// min/max pairs of 2k samples in time order (`oos_hal::dho::pairs`, docs/fork/compress.md), decoded.
fn compressed(k: u32, sig: &dyn Fn(usize, usize, usize) -> f64) -> Frame {
    let (raw, _, s, p) = frames_of(1, 100_000, 1, sig);
    let s = oos_hal::dho::seq::Settings { compress: k, ..s };
    let codes: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|&b| u16::from_le_bytes(b)).collect();
    let mut bytes = vec![0u8; oos_hal::dho::seq::frame_bytes(&s, &p)];
    let pairs = oos_hal::dho::pairs::model(&codes, k as usize, oos_hal::dho::pairs::LAYOUT);
    for (b, x) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(pairs) {
        *b = x.to_le_bytes();
    }
    crate::board::dho::hw::decode(&bytes, &s, &p, 0)
}

// Break it catches (#1015): a frame read at the full rate with the FPGA compression whose only crossing of the level
// lies outside the near window moved there in Normal or Single, on the fast path or the record path, or counted as
// triggered in Auto; its hardware point not taken at the timing of the pairs (`pre` over k).
#[test]
fn a_compressed_full_rate_frame_with_only_a_far_crossing_keeps_the_hardware_point() {
    let m = model(1e-5, false, false);
    let auto = Model { trig_mode: TrigMode::Auto, ..m.clone() };
    let window = m.time_per_div() as f64 * HDIV as f64;
    let (w, h) = (970, 448);
    let draw = |m: &Model, f: &Frame| {
        let (mut a, mut st) = (Phosphor::new(w, h), ([0u64; 4], (0.0, 0.0)));
        let t = draw_frame(&mut a, m, f, Some(Stats { edges: &mut st.0, off: &mut st.1 }));
        (t, a, st.0, st.1)
    };
    for k in [4u32, 16] {
        let mut f = compressed(k, &far_step);
        let pre = 50_000 / k as usize;
        assert!(f.full_rate && f.envelope && f.pre == pre && f.dt == k as f64 / 1.25e9, "k {k}");
        // the step lies 20,000 / k pairs' points from `pre`, past the near window and within half a screen
        let near = oos_dsp::edges::near::near_span(crate::wave::near_col(window / f.dt));
        let far = 20_000 / k as usize;
        assert!(near < far && far < (window / f.dt) as usize / 2, "k {k}: near {near}, far {far}");
        let at_pre = draw(&Model { trig_level: 5.0, ..m.clone() }, &f).1;
        // Normal and Single: every frame was triggered, at the hardware point, on the workers and the record path
        // (`to_record`, the sparse path)
        for mode in [TrigMode::Normal, TrigMode::Single] {
            let m = Model { trig_mode: mode, ..m.clone() };
            let (t, ph, edges, _) = draw(&m, &f);
            assert!(t && edges == [0, 0, 0, 1] && ph.map[0] == at_pre.map[0], "k {k}, {mode:?}: {edges:?}");
            let rec = crate::wave::trigger_point(&f, &m, 3600, window, -window / 2.0);
            assert_eq!(rec, Some(pre as f64), "k {k}, {mode:?}, record path");
        }
        // Auto: not triggered (a frame of the timeout), the same picture; the record path has no trigger
        let (t, ph, edges, _) = draw(&auto, &f);
        assert!(!t && edges == [0, 0, 0, 1] && ph.map[0] == at_pre.map[0], "k {k}, Auto: {edges:?}");
        assert_eq!(crate::wave::trigger_point(&f, &auto, 3600, window, -window / 2.0), None, "k {k}, Auto");
        // the same pairs without the flag (a decimated read): both paths find the step where its pairs put it
        let m = Model { trig_mode: TrigMode::Normal, ..m.clone() };
        f.full_rate = false;
        let (t, _, edges, off) = draw(&m, &f);
        assert!(t && edges == [0, 0, 1, 0] && (off.1 - far as f64).abs() < 8.0, "k {k}: {edges:?} {off:?}");
        let rec = crate::wave::trigger_point(&f, &m, 3600, window, -window / 2.0);
        assert!(rec.is_some_and(|r| (r - (pre + far) as f64).abs() < 8.0), "k {k}, record path: {rec:?}");
    }
}

// Break it catches: an Auto frame of the live compression (k > 1, min/max pairs) whose falling crossing lies near the
// trigger point but beyond its column, left out as fired on the other slope: where the signal is within the pairs'
// spread of the level, their minima and maxima cross it in both directions, which on a frame of samples would show the
// hardware fired there (`wave::other_slope`). A frame of the timeout of the compression keeps the Auto rule.
#[test]
fn an_auto_frame_of_pairs_near_a_crossing_of_the_other_slope_stays() {
    let m = model(1e-5, false, false);
    let auto = Model { trig_mode: TrigMode::Auto, ..m.clone() };
    let window = m.time_per_div() as f64 * HDIV as f64;
    // a fall of 1 V per 10,000 samples through the level 640 samples after the hardware point, 0.1 V of noise from
    // sample to sample: the pairs straddle the level for 1000 samples either side of the crossing
    let fall = |_k: usize, _c: usize, i: usize| {
        let v = (-(i as f64 - 50_640.0) / 10_000.0).clamp(-1.0, 1.0);
        v + if i % 2 == 0 { 0.1 } else { -0.1 }
    };
    for k in [4u32, 16] {
        let f = compressed(k, &fall);
        assert!(f.full_rate && f.envelope && f.pre == 50_000 / k as usize, "k {k}");
        let col = (window / 970.0 / f.dt).floor() as usize;
        let src = &f.ch[0];
        let refine =
            |m: &Model| refine_edge(m, &f, col, |e| oos_dsp::edges::near::edge_smooth_near(src, f.pre, e, |_| true));
        // the pairs cross the level upwards within `NEAR_PAD` of the trigger point, and the fall lies beyond its column
        let up = oos_dsp::edges::near::edge_smooth_near(
            src,
            f.pre,
            EdgeSeek::new(0.0, 0.0, true, false, oos_dsp::edges::near::NEAR_PAD, 1),
            |_| true,
        );
        assert!(up.0.is_some(), "k {k}: no crossing of the pairs near the trigger point");
        assert!(640 / k as usize > col + 16, "k {k}: the fall within the trigger point's column");
        let t = refine(&auto);
        assert!(!t.wrong && !t.triggered, "k {k}, Auto: left out");
        let mut ph = Phosphor::new(970, 448);
        draw_frame(&mut ph, &auto, &f, None);
        assert!(ph.map[0].iter().any(|&x| x > 0), "k {k}, Auto: not drawn");
        // Normal: every frame was triggered, the fall is the other slope
        let t = refine(&Model { trig_mode: TrigMode::Normal, ..m.clone() });
        assert!(t.wrong, "k {k}, Normal: the fall drawn");
    }
}
