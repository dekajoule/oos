// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! One frame, two consumers (draw-pipeline plan, step 4; ADR 0098: drawing and record consumers cannot silently
//! disagree about the same capture): the workers' trigger (`refine_edge`, as `draw_frame` refines it) and the record
//! path's (`wave::trigger_point`, which `to_record`, the record read again in STOP and the measurements take) under the
//! one near rule (`EdgeSeek::near`, `wave::trig_near_only`): a filtered trigger path, an edge trigger read at the full
//! rate.

use super::*;

// Break it catches: with AC or LF-reject coupling the record path moving a dense frame to a crossing of the software
// level far from the hardware point while the workers draw it at that point (the picture and the record of one
// capture a near window or more apart), the two searching near windows of different widths (the workers' counted in
// their map's columns, the record path's in its 3600 points: a crossing between the two drawn there and recorded at
// the hardware point, so STOP moved the trace), or the two taking different crossings within the near window; DC
// searching less than half a screen in either on a decimated read, or more than the near window on a full-rate one. A
// 100,000-point frame at 10 us/div, the hardware point at sample 50,000, drawn 1024 and 970 columns wide (the near
// window does not follow the map's width).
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
    for w in [1024, 970] {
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
