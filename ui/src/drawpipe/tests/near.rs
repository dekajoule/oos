// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! One frame, two consumers (draw-pipeline plan, step 4; ADR 0098: drawing and record consumers cannot silently
//! disagree about the same capture): the workers' trigger (`refine_edge`, as `draw_frame` refines it) and the record
//! path's (`wave::trigger_point`, which `to_record`, the record read again in STOP and the measurements take) under the
//! one near rule (`EdgeSeek::near`, `wave::trig_near_only`): a filtered trigger path, an edge trigger read at the full
//! rate; and the workers' own search under it, on the codes path too, on maps of any width.

use super::*;

// Break it catches: with AC or LF-reject coupling the record path moving a dense frame to a crossing of the software
// level far from the hardware point while the workers draw it at that point (the picture and the record of one
// capture a near window or more apart), the two searching near windows of different widths (the workers' counted in
// their map's columns, the record path's in its 3600 points: a crossing between the two drawn there and recorded at
// the hardware point, so STOP moved the trace), or the two taking different crossings within the near window; DC
// searching less than half a screen in either on a decimated read, or more than the near window on a full-rate one. A
// 100,000-point frame at 10 us/div, the hardware point at sample 50,000, drawn 1024, 970 and 1920 columns wide (the
// near window does not follow the map's width).
#[test]
fn the_workers_and_the_record_path_take_one_origin_for_a_dense_frame() {
    // a ripple of `period` samples on -0.5 V rising through its middle at the hardware point, and a step to +1 V at
    // sample 70,000 (2 div away): the frame mean puts the software level at about -0.05 V, which a ripple of 0.3 V
    // does not reach and one of 0.6 V crosses about 270 (period 2000), 810 (6000) or 1100 (8000) samples after the
    // hardware point; the latter two lie beyond the near window of the record's points (16 * 34 + 64 = 608 samples)
    // and within that of a screen column (about 2000)
    let ripple = |a: f64, period: f64| {
        move |_k: usize, _c: usize, i: usize| {
            if i < 70_000 {
                a * ((i as f64 - 50_000.0) / period * std::f64::consts::TAU).sin() - 0.5
            } else {
                1.0
            }
        }
    };
    let mut m = model(1e-5, false, false);
    m.trig_mode = TrigMode::Normal;
    // the record path's near window before it took the screen column's: 16 of its points of 34 samples, and the pad
    let points = oos_dsp::edges::near::near_span(34) as f64;
    for w in [1024, 970, 1920] {
        // read at the full rate, or decimated (`Frame::full_rate` false) to 500 MSa/s: a screen of 50,000 samples, so
        // that the step 20,000 samples out lies within half a screen and the record still fills the screen there
        for (coup, full, a, period, want, beyond) in [
            (TrigCoup::Ac, true, 0.3, 2000.0, Some(50_000.0), 0.0),
            (TrigCoup::LfReject, true, 0.3, 2000.0, Some(50_000.0), 0.0),
            (TrigCoup::Ac, true, 0.6, 2000.0, None, 0.0),
            (TrigCoup::Ac, true, 0.6, 6000.0, None, points),
            (TrigCoup::LfReject, true, 0.6, 6000.0, None, points),
            (TrigCoup::Ac, true, 0.6, 8000.0, None, points),
            (TrigCoup::LfReject, true, 0.6, 8000.0, None, points),
            (TrigCoup::Dc, false, 0.3, 2000.0, Some(70_000.0), 0.0),
            (TrigCoup::Dc, true, 0.3, 2000.0, Some(50_000.0), 0.0),
            (TrigCoup::Dc, true, 0.6, 8000.0, None, points),
        ] {
            m.trig_coup = coup;
            let (bytes, _, s, mut p) = frames_of(1, 100_000, 1, &ripple(a, period));
            if !full {
                (p.rate, p.dot_fs) = (p.rate * 2 / 5, p.dot_fs * 5 / 2);
            }
            let mut f = Frame::default();
            dec(&s, &p)(&bytes, &mut f);
            assert_eq!((f.pre, f.full_rate), (50_000, full));
            let tdiv = m.time_per_div() as f64;
            let x_per_sample = f.dt / tdiv * w as f64 / HDIV as f64;
            let col = (1.0 / x_per_sample).floor().clamp(1.0, 256.0) as usize;
            let src = &f.ch[m.trig_src];
            let drawn =
                refine_edge(&m, &f, col, |e| oos_dsp::edges::near::edge_smooth_near(src, f.pre, e, |_| true)).ti;
            let window = tdiv * HDIV as f64;
            let record = crate::wave::trigger_point(&f, &m, 3600, window, m.delay as f64 - window / 2.0)
                .unwrap_or_else(|| panic!("{w} {coup:?} {a} {period}: the record path found no trigger"));
            let what = format!("{w} columns, {coup:?} full rate {full}, {a} {period}");
            // the workers smooth to a column, the record path to one of its 3600 points: within one column of each
            // other
            assert!((drawn - record).abs() <= col as f64, "{what}: drawn at {drawn}, the record at {record}");
            match want {
                Some(t) => assert!((record - t).abs() <= col as f64, "{what}: origin {record} instead of {t}"),
                None => {
                    let near = oos_dsp::edges::near::near_span(crate::wave::near_col(window / f.dt)) as f64;
                    let d = (record - f.pre as f64).abs();
                    assert!(record != f.pre as f64 && d > beyond && d <= near, "{what}: {record}");
                }
            }
        }
    }
}

// Break it catches (AC and LF-reject trigger coupling): a frame moved to a level crossing far from the hardware
// trigger point (the trace jumps), the codes path refused or another picture from it, a crossing in the near window
// not taken; a frame of the other slope (#581) drawn; DC and HF reject no longer searching up to half a screen; a map
// wider than the near window's 1024 columns (HDMI, 1920) decoding the whole frame for a frame without a near edge.
#[test]
fn a_filtered_trigger_path_stays_near_the_hardware_point() {
    for w in [970, 1024, 1440, 1920] {
        filtered_trigger_path_at(w);
    }
}

fn filtered_trigger_path_at(w: usize) {
    let h = 448;
    // a ripple of 2000 samples a period, rising through its middle at the hardware point (sample 50,000), on -0.5 V,
    // and a step to +1 V at sample 70,000: the frame mean puts the software level at about -0.05 V, which the ripple of
    // 0.3 V does not reach and the step crosses 20,000 samples (2 div) from the hardware point; at 0.6 V it crosses
    // about 270 samples after it (within the near window)
    let ripple = |a: f64| {
        move |_k: usize, _c: usize, i: usize| {
            let r = a * ((i as f64 - 50_000.0) / 2000.0 * std::f64::consts::TAU).sin();
            if i < 70_000 {
                r - 0.5
            } else {
                1.0
            }
        }
    };
    // read at the full rate, or at half of it (decimated: `Frame::full_rate` false)
    let read = |m: &Model, sig: &dyn Fn(usize, usize, usize) -> f64, full: bool| {
        let (bytes, fb, s, mut p) = frames_of(1, 100_000, 1, sig);
        if !full {
            (p.rate, p.dot_fs) = (p.rate / 2, p.dot_fs * 2);
        }
        let f = crate::board::dho::hw::decode(&bytes, &s, &p, 0);
        assert_eq!(f.pre, 50_000);
        let (mut a, mut b) = (Phosphor::new(w, h), Phosphor::new(w, h));
        let (mut sa, mut sb) = (([0u64; 4], (0.0, 0.0)), ([0u64; 4], (0.0, 0.0)));
        let ta = draw_frame(&mut a, m, &f, Some(Stats { edges: &mut sa.0, off: &mut sa.1 }));
        let mut g = Frame::default();
        let lay = crate::board::dho::hw::codes_into(&bytes[..fb], &s, &p, 0, &mut g).expect("raw frame");
        let tb = draw_frame_codes(&mut b, m, &g, &bytes[..fb], &lay, Some(Stats { edges: &mut sb.0, off: &mut sb.1 }));
        let coup = m.trig_coupling();
        assert!(
            tb == Some(ta) && a.map[0] == b.map[0] && sa == sb,
            "{w} {:?}: the codes path differs or refused",
            coup
        );
        (ta, a, sa)
    };
    let draw = |m: &Model, sig: &dyn Fn(usize, usize, usize) -> f64| read(m, sig, true);
    // a falling step at the hardware point (1.2 V to -1 V), rising to +1 V at sample 70,000 (software level about
    // 0.7 V): only the other slope near the hardware point, the set one 2 div away
    let fall = |_k: usize, _c: usize, i: usize| match i {
        0..50_000 => 1.2,
        50_000..70_000 => -1.0,
        _ => 1.0,
    };
    // falling through the frame mean at the hardware point only: no rising edge within half a screen (#581)
    let other =
        |_k: usize, _c: usize, i: usize| -0.6 * ((i as f64 - 50_000.0) / 100_000.0 * std::f64::consts::PI).sin();
    let mut m = model(1e-5, false, false);
    m.trig_mode = TrigMode::Normal;
    // where a frame lies with its trace at the hardware point: a level no sample reaches
    let at_pre = |sig: &dyn Fn(usize, usize, usize) -> f64| draw(&Model { trig_level: 5.0, ..m.clone() }, sig).1;
    let (ripple_at_pre, fall_at_pre) = (at_pre(&ripple(0.3)), at_pre(&fall));
    for coup in [TrigCoup::Ac, TrigCoup::LfReject] {
        m.trig_coup = coup;
        let wide = WIDE.with(|n| n.get());
        let (t, ph, (edges, off)) = draw(&m, &ripple(0.3));
        assert!(
            t && edges == [0, 0, 0, 1] && ph.map[0] == ripple_at_pre.map[0],
            "{w} {:?}: {:?} {:?}",
            coup,
            edges,
            off
        );
        // nothing near the hardware point: the codes path decoded the near window only, on any width of the map
        assert_eq!(WIDE.with(|n| n.get()), wide, "{w} columns, {:?}: wide search", coup);
        let (t, ph, (edges, off)) = draw(&m, &fall);
        assert!(t && edges == [0, 0, 0, 1] && ph.map[0] == fall_at_pre.map[0], "{w} {:?}: {:?} {:?}", coup, edges, off);
        let (t, ph, (edges, off)) = draw(&m, &ripple(0.6));
        assert!(
            t && edges == [0, 0, 1, 0] && (off.1 - 270.0).abs() < 40.0,
            "{w} {:?}: {:?} off {:?}",
            coup,
            edges,
            off
        );
        assert!(ph.map[0] != ripple_at_pre.map[0]);
        let (t, ph, _) = draw(&m, &other);
        assert!(!t && ph.map[0].iter().all(|&x| x == 0), "{w} {:?}: the other slope drawn", coup);
    }
    // DC and HF reject on a decimated read: the step, 20,000 samples away, is the edge
    for coup in [TrigCoup::Dc, TrigCoup::HfReject] {
        m.trig_coup = coup;
        let (_, _, (edges, off)) = read(&m, &ripple(0.3), false);
        assert!(edges == [0, 0, 1, 0] && (off.1 - 20_000.0).abs() < 100.0, "{w} {:?}: {:?} off {:?}", coup, edges, off);
    }
}
