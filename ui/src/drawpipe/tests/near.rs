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

/// A 1 kHz sine of 1 Vpp at 312.5 MSa/s (four channels at the full rate), with glitches of +-50 to 70 mV every 4 to
/// 6 us, each half `width` samples wide (a pseudo-random train, seed `seed`), as the built-in generator shows them.
/// Cut out as the hardware reads a frame at 20 us/div that it fired on the falling slope: 125,000 samples, the trigger
/// point at sample 62,500 the first crossing of the level 0 V upwards after the rising comparator armed (below
/// -60 mV, 0.3 div at 200 mV/div) once the sine has fallen through the level. Returns the frame and how many samples
/// its trigger point lies after that falling crossing.
fn noisy_sine_fired_on_the_fall(seed: u64, width: usize) -> (Frame, usize) {
    let (f, after) = noisy_sine_fired(seed, width, (false, true), (0.0, 0.06));
    (f, after as usize)
}

/// As `noisy_sine_fired_on_the_fall`, the sine rising (`rise_sine`) or falling through 0 V, fired by the comparator of
/// the direction `rising` with the `level` and hysteresis `band` of the hardware (which the samples' volts need not
/// match, trigger.md 2.3 and 8): on the other slope its first edge after the sine's crossing, on the sine's own slope
/// its first edge from 160 us before it. Returns the frame and how many samples its trigger point lies after the
/// sine's crossing.
fn noisy_sine_fired(
    seed: u64,
    width: usize,
    (rise_sine, rising): (bool, bool),
    (level, band): (f32, f32),
) -> (Frame, isize) {
    let dt = 1.0 / 312.5e6;
    // the sine crosses 0 V at sample 200,000
    let n = 400_000;
    let phase = if rise_sine { 0.0 } else { std::f64::consts::PI };
    let mut v: Vec<f32> = (0..n)
        .map(|i| (0.5 * ((i as f64 - 200_000.0) * dt * 1e3 * std::f64::consts::TAU + phase).sin()) as f32)
        .collect();
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    let mut next = |k: u64| {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (x >> 33) % k
    };
    let mut i = next(1250) as usize;
    while i + 2 * width < n {
        // a glitch rings: one half up, one down, in either order
        let a = (50 + next(21)) as f32 * 1e-3 * if next(2) == 0 { 1.0 } else { -1.0 };
        v[i..i + width].iter_mut().for_each(|y| *y += a);
        v[i + width..i + 2 * width].iter_mut().for_each(|y| *y -= a);
        i += 1250 + next(625) as usize;
    }
    // the comparator: its first edge after the other slope's crossing, or on the sine's own slope
    let from = if rise_sine == rising { 150_000 } else { 200_000 };
    let fired = oos_dsp::edges::trigger_edges(&v[from..from + 100_000], level, band)
        .into_iter()
        .find(|e| e.rising == rising)
        .expect("the comparator fires");
    let pre = from + fired.t.ceil() as usize;
    let ch = std::array::from_fn(|c| if c == 0 { v[pre - 62_500..pre + 62_500].to_vec() } else { vec![0.0; 125_000] });
    (Frame { pre: 62_500, dt, ch, full_rate: true, ..Frame::default() }, pre as isize - 200_000)
}

/// 20 us/div, four channels (312.5 MSa/s is their full rate), CH1 at 200 mV/div, Peak (at the full rate a plain
/// frame), edge rising at 0 V on CH1, DC.
fn auto_sweep_model() -> Model {
    let mut m = model(2e-5, false, false);
    (m.ch[0].vscale, m.acq) = (10, AcqMode::Peak);
    m.ch.iter_mut().for_each(|c| c.on = true);
    assert!(!crate::wave::drawn_as_record(&Frame { dt: 1.0 / 312.5e6, ..Frame::default() }, &m));
    m
}

// Break it catches (Auto sweep, noise above the trigger hysteresis): a full-rate frame the hardware fired on the
// falling slope of a slow sine, its falling crossing more than the near window's column from the trigger point, drawn
// at the trigger point as a frame of the timeout (a second, mirrored trace through the trigger point), by the workers
// on the decoded frame or on its codes, or by the record path where its smoothing shows no edge of the set direction;
// glitches of 13 and 32 ns a half, which the smoothing to a screen column hides.
#[test]
fn an_auto_frame_fired_on_the_other_slope_by_noise_is_not_drawn() {
    let m = auto_sweep_model();
    assert_eq!(m.trig_mode, TrigMode::Auto);
    let col = (m.time_per_div() as f64 * HDIV as f64 / 970.0 / (1.0 / 312.5e6)).floor() as usize;
    let (mut far, mut frames, mut records) = (0, 0, 0);
    for width in [4, 10] {
        for seed in 0..12 {
            let (f, after) = noisy_sine_fired_on_the_fall(seed, width);
            frames += 1;
            far += usize::from(after > col + 16);
            let src = &f.ch[0];
            let t = refine_edge(&m, &f, col, |e| oos_dsp::edges::near::edge_smooth_near(src, f.pre, e, |_| true));
            assert!(
                t.wrong && !t.triggered,
                "width {width} seed {seed}: drawn, {after} samples after the fall {:?}",
                t.class
            );
            let mut ph = Phosphor::new(970, 448);
            assert!(!draw_frame(&mut ph, &m, &f, None) && ph.map[0].iter().all(|&x| x == 0), "{width} {seed}: drawn");
            // the workers' codes path, on the read-out words of the four channels
            let (bytes, fb, s, p) = frames_of(0xf, 125_000, 1, &|_, c, i| if c == 0 { src[i] as f64 } else { 0.0 });
            let mut g = Frame::default();
            let lay = crate::board::dho::hw::codes_into(&bytes[..fb], &s, &p, 0, &mut g).expect("raw frame");
            assert_eq!((g.pre, g.full_rate), (f.pre, true));
            let mut ph = Phosphor::new(970, 448);
            let drawn = draw_frame_codes(&mut ph, &m, &g, &bytes[..fb], &lay, None);
            assert!(drawn == Some(false) && ph.map[0].iter().all(|&x| x == 0), "{width} {seed}: drawn from the codes");
            let window = m.time_per_div() as f64 * HDIV as f64;
            // the record path smooths to one of its 3600 points (17 samples), where a glitch of 10 samples a half
            // can still arm and fire the comparators of the set direction at the trigger point: it then keeps that
            // edge, as before. Where it sees no such edge it decides as the workers.
            let rec = crate::wave::trigger_point(&f, &m, 3600, window, -window / 2.0);
            let own = (window / 3600.0 / f.dt).floor() as usize;
            let seen = oos_dsp::edges::near::edge_smooth(
                src,
                f.pre,
                EdgeSeek::new(0.0, 0.06, true, false, 31_250, own).near(crate::wave::near_col(window / f.dt)),
                |_| true,
            )
            .0;
            assert_eq!(rec, seen, "width {width} seed {seed}: the record path");
            records += usize::from(rec.is_none());
        }
    }
    // the case of the fault: most frames fire microseconds after the fall, beyond the old `near`
    assert!(far * 2 > frames, "{far} of {frames} frames beyond the trigger point's column");
    assert!(records * 2 > frames, "the record path decided {records} of {frames} frames as the workers");
}

// Break it catches: an Auto frame of the timeout left out (a flat source at, or away from, the level; a slow clean
// sine whose falling crossing lies 300 samples from the trigger point), a frame of the set slope left out, Normal and
// Single no longer leaving out a frame of the other slope, or the fast path of a frame with its edge near the trigger
// point running more searches than the one, a frame without one a search over more than `NEAR_PAD` samples of the
// raw samples or the wide search.
#[test]
fn auto_timeout_frames_stay_and_normal_and_single_keep_their_rule() {
    let m = auto_sweep_model();
    let dt = 1.0 / 312.5e6;
    let col = (m.time_per_div() as f64 * HDIV as f64 / 970.0 / dt).floor() as usize;
    let frame = |sig: &dyn Fn(usize) -> f64| Frame {
        pre: 62_500,
        dt,
        ch: std::array::from_fn(|c| (0..125_000).map(|i| if c == 0 { sig(i) as f32 } else { 0.0 }).collect()),
        full_rate: true,
        ..Frame::default()
    };
    // a sine of 1 Vpp at `hz` that crosses 0 V `d` samples after the trigger point, falling (`s` -1) or rising (+1)
    let sine = |hz: f64, s: f64, d: f64| {
        move |i: usize| s * 0.5 * ((i as f64 - 62_500.0 - d) * dt * hz * std::f64::consts::TAU).sin()
    };
    let noise = |i: usize| ((i as u64).wrapping_mul(2654435761) % 1000) as f64 * 6e-6 - 3e-3;
    // the searches `refine_edge` runs: (span, smoothing)
    let run = |m: &Model, f: &Frame| {
        let mut seen = Vec::new();
        let src = &f.ch[0];
        let t = refine_edge(m, f, col, |e| {
            seen.push((e.span, e.l));
            oos_dsp::edges::near::edge_smooth_near(src, f.pre, e, |_| true)
        });
        (t, seen)
    };
    let narrow = oos_dsp::edges::near::near_span(crate::wave::near_col(m.time_per_div() as f64 * HDIV as f64 / dt));
    let pad = oos_dsp::edges::near::NEAR_PAD;
    for (what, f) in [
        ("flat at the level", frame(&noise)),
        ("flat away from the level", frame(&|i| 0.3 + noise(i))),
        ("a clean fall 300 samples on", frame(&sine(1e3, -1.0, 300.0))),
    ] {
        let (t, seen) = run(&m, &f);
        assert!(!t.wrong && !t.triggered && t.ti == f.pre as f64, "{what}: {seen:?}");
        let mut ph = Phosphor::new(970, 448);
        draw_frame(&mut ph, &m, &f, None);
        assert!(ph.map[0].iter().any(|&x| x > 0), "Auto, {what}: left out");
        // beyond today's two searches of the near window only the raw ones of `NEAR_PAD` samples, and the wide
        // search only where the near window holds a crossing of the other direction
        let wide = what != "flat away from the level";
        assert!(
            seen.iter().all(|&(span, l)| span <= narrow && (l > 1 || span <= pad) || wide && span > narrow),
            "{what}: {seen:?}"
        );
        assert!(seen.len() <= 2 + usize::from(wide) + 2, "{what}: {seen:?}");
    }
    // the set slope near the trigger point, armed within the near window (50 kHz): the one search, as before; a slow
    // one (1 kHz) arms outside it and is drawn at the trigger point as before, after two raw searches
    let (t, seen) = run(&m, &frame(&sine(5e4, 1.0, 0.0)));
    assert!(!t.wrong && t.triggered && seen.len() == 1, "{seen:?}");
    let (t, seen) = run(&m, &frame(&sine(1e3, 1.0, 0.0)));
    assert!(!t.wrong && t.ti == 62_500.0 && seen.iter().all(|&(span, l)| span <= narrow && (l > 1 || span <= pad)));
    assert!(seen.len() <= 4, "{seen:?}");
    // Normal and Single: every frame was triggered; the clean fall is the other slope and is left out, the rise drawn
    for mode in [TrigMode::Normal, TrigMode::Single] {
        let m = Model { trig_mode: mode, ..m.clone() };
        let (t, _) = run(&m, &frame(&sine(1e3, -1.0, 300.0)));
        assert!(t.wrong && !t.triggered, "{mode:?}: the fall drawn");
        let (t, seen) = run(&m, &frame(&sine(5e4, 1.0, 0.0)));
        assert!(!t.wrong && t.triggered && seen.len() == 1, "{mode:?}: {seen:?}");
        // a noisy fall whose glitches (40 samples a half) the smoothing shows near the trigger point
        let (t, _) = run(&m, &noisy_sine_fired_on_the_fall(3, 40).0);
        assert!(t.wrong, "{mode:?}: the noisy fall drawn");
    }
}

// Break it catches: the Auto rule of a frame the hardware fired on taken from the samples with AC, LF-reject or
// HF-reject trigger coupling, whose comparators decide on a filtered signal that the samples do not hold (trigger.md
// 2.5): the noisy frames fired on the fall, as frames of the timeout to these couplings, left out although their fall
// lies beyond the trigger point's column. DC leaves them out (the test above).
#[test]
fn a_filtered_auto_trigger_keeps_the_timeout_rule() {
    let dc = auto_sweep_model();
    let col = (dc.time_per_div() as f64 * HDIV as f64 / 970.0 / (1.0 / 312.5e6)).floor() as usize;
    for coup in [TrigCoup::Ac, TrigCoup::LfReject, TrigCoup::HfReject] {
        let m = Model { trig_coup: coup, ..dc.clone() };
        let mut far = 0;
        for seed in 0..12 {
            let (f, after) = noisy_sine_fired_on_the_fall(seed, 4);
            assert_eq!(
                (crate::wave::fired_point(&dc, &f), crate::wave::fired_point(&m, &f)),
                (Some(f.pre), None),
                "{coup:?}"
            );
            if after <= col + 16 + oos_dsp::edges::near::NEAR_PAD {
                continue;
            }
            far += 1;
            let src = &f.ch[0];
            let t = refine_edge(&m, &f, col, |e| oos_dsp::edges::near::edge_smooth_near(src, f.pre, e, |_| true));
            assert!(!t.wrong, "{coup:?} seed {seed}: left out, {after} samples after the fall");
            let mut ph = Phosphor::new(970, 448);
            draw_frame(&mut ph, &m, &f, None);
            assert!(ph.map[0].iter().any(|&x| x > 0), "{coup:?} seed {seed}: not drawn");
        }
        assert!(far * 2 > 12, "{coup:?}: {far} of 12 frames beyond the trigger point's column");
    }
}

// Break it catches: a hardware-averaged Auto frame (`Frame::hw_avg`) left out because its samples, the mean of several
// acquisitions and not the ones that armed and fired the comparator, show the other slope: the noisy frames fired on
// the fall, left out as they are (`wrong`, not drawn), stay and are drawn once flagged as averaged by the hardware,
// where their fall lies beyond the trigger point's column.
#[test]
fn a_hardware_averaged_auto_frame_keeps_the_timeout_rule() {
    let m = auto_sweep_model();
    let col = (m.time_per_div() as f64 * HDIV as f64 / 970.0 / (1.0 / 312.5e6)).floor() as usize;
    let mut far = 0;
    for seed in 0..12 {
        let (plain, after) = noisy_sine_fired_on_the_fall(seed, 4);
        if after <= col + 16 + oos_dsp::edges::near::NEAR_PAD {
            continue;
        }
        far += 1;
        let avg = Frame { hw_avg: true, ..plain.clone() };
        assert_eq!((crate::wave::fired_point(&m, &plain), crate::wave::fired_point(&m, &avg)), (Some(plain.pre), None));
        for (f, left_out) in [(&plain, true), (&avg, false)] {
            let src = &f.ch[0];
            let t = refine_edge(&m, f, col, |e| oos_dsp::edges::near::edge_smooth_near(src, f.pre, e, |_| true));
            let mut ph = Phosphor::new(970, 448);
            draw_frame(&mut ph, &m, f, None);
            let drawn = ph.map[0].iter().any(|&x| x > 0);
            let what = format!("seed {seed}, hw_avg {}, {after} samples after the fall", f.hw_avg);
            assert_eq!((t.wrong, drawn), (left_out, !left_out), "{what}");
        }
    }
    assert!(far * 2 > 12, "{far} of 12 frames beyond the trigger point's column");
}

// Break it catches: an Auto frame of the timeout left out because its samples cross the level in the set direction
// near its trigger point without having fired the comparator: noise smaller than half the hysteresis (`FIRED_BAND`)
// crossing the level at the trigger point of a clean slow fall (the comparator never armed), and a crossing that did
// fire it but lies more than `FIRED_AT` samples from the trigger point (a frame of the timeout landing next to one).
// Before, any crossing without hysteresis within `NEAR_PAD` samples counted as fired. Normal leaves the clean fall out
// as before.
#[test]
fn an_auto_frame_with_a_crossing_that_did_not_fire_stays() {
    let m = auto_sweep_model();
    let dt = 1.0 / 312.5e6;
    let col = (m.time_per_div() as f64 * HDIV as f64 / 970.0 / dt).floor() as usize;
    let pad = oos_dsp::edges::near::NEAR_PAD;
    let up = |f: &Frame, span: usize, hyst: f32| {
        let s = EdgeSeek::new(0.0, hyst, true, false, span, 1);
        oos_dsp::edges::near::edge_smooth_near(&f.ch[0], f.pre, s, |_| true).0
    };
    let check = |what: &str, f: &Frame| {
        let src = &f.ch[0];
        let run =
            |m: &Model| refine_edge(m, f, col, |e| oos_dsp::edges::near::edge_smooth_near(src, f.pre, e, |_| true));
        let t = run(&m);
        assert!(!t.wrong && !t.triggered && t.ti == f.pre as f64, "Auto, {what}: left out");
        let mut ph = Phosphor::new(970, 448);
        draw_frame(&mut ph, &m, f, None);
        assert!(ph.map[0].iter().any(|&x| x > 0), "Auto, {what}: not drawn");
        let (bytes, fb, s, p) = frames_of(0xf, 125_000, 1, &|_, c, i| if c == 0 { src[i] as f64 } else { 0.0 });
        let mut g = Frame::default();
        let lay = crate::board::dho::hw::codes_into(&bytes[..fb], &s, &p, 0, &mut g).expect("raw frame");
        assert_eq!((g.pre, g.full_rate), (62_500, true));
        g.pre = f.pre;
        let mut ph = Phosphor::new(970, 448);
        assert_eq!(draw_frame_codes(&mut ph, &m, &g, &bytes[..fb], &lay, None), Some(false), "{what}: codes");
        assert!(ph.map[0].iter().any(|&x| x > 0), "Auto, {what}: not drawn from the codes");
        run(&Model { trig_mode: TrigMode::Normal, ..m.clone() })
    };
    // a 1 kHz sine of 1 Vpp falling through 0 V 300 samples after the trigger point (+3 mV there), +-25 mV of noise
    // from sample to sample: it crosses the level both ways at every sample, less than half the 60 mV hysteresis
    let fall = Frame {
        pre: 62_500,
        dt,
        ch: std::array::from_fn(|c| {
            (0..125_000)
                .map(|i| {
                    let v = -0.5 * ((i as f64 - 62_800.0) * dt * 1e3 * std::f64::consts::TAU).sin();
                    (if c == 0 { v + if i % 2 == 0 { 0.025 } else { -0.025 } } else { 0.0 }) as f32
                })
                .collect()
        }),
        full_rate: true,
        ..Frame::default()
    };
    let band = 0.06 * crate::wave::FIRED_BAND;
    assert!(up(&fall, 1, 0.0).is_some() && up(&fall, pad, band).is_none(), "the noise crosses, it does not fire");
    assert!(up(&fall, 31_250, band).is_none_or(|t| (t - 62_500.0).abs() > crate::wave::FIRED_AT), "armed near pre");
    assert!(check("noise below half the hysteresis", &fall).wrong, "Normal: the fall drawn");
    // the noisy frames fired on the fall, their trigger point moved beyond `FIRED_AT` from the crossing that fired
    let off = crate::wave::FIRED_AT as isize + 40;
    for seed in 0..6 {
        for d in [-off, off] {
            let (mut f, _) = noisy_sine_fired_on_the_fall(seed, 4);
            f.pre = (f.pre as isize + d) as usize;
            assert!(up(&f, pad, 0.0).is_none_or(|t| (t - f.pre as f64).abs() > crate::wave::FIRED_AT), "{seed} {d}");
            check(&format!("seed {seed}, {d} samples off"), &f);
        }
    }
}

/// Whether the workers leave frame `f` out under `m`, on the decoded frame and on its codes (they must agree).
fn left_out(m: &Model, f: &Frame, what: &str) -> bool {
    let col = (m.time_per_div() as f64 * HDIV as f64 / 970.0 / f.dt).floor() as usize;
    let src = &f.ch[0];
    let t = refine_edge(m, f, col, |e| oos_dsp::edges::near::edge_smooth_near(src, f.pre, e, |_| true));
    let mut ph = Phosphor::new(970, 448);
    draw_frame(&mut ph, m, f, None);
    let drawn = ph.map[0].iter().any(|&x| x > 0);
    assert_eq!(t.wrong, !drawn, "{what}: {:?}", t.class);
    let (bytes, fb, s, p) = frames_of(0xf, 125_000, 1, &|_, c, i| if c == 0 { src[i] as f64 } else { 0.0 });
    let mut g = Frame::default();
    let lay = crate::board::dho::hw::codes_into(&bytes[..fb], &s, &p, 0, &mut g).expect("raw frame");
    g.pre = f.pre;
    let mut ph = Phosphor::new(970, 448);
    draw_frame_codes(&mut ph, m, &g, &bytes[..fb], &lay, None);
    assert_eq!(ph.map[0].iter().any(|&x| x > 0), drawn, "{what}: the codes decide otherwise");
    t.wrong
}

// Break it catches (the unit's case, trigger.md 7): an Auto frame fired on the other slope by noise drawn because its
// trigger point is not the sample the samples show the comparator firing on: up to 48 samples before or after that
// crossing, or a comparator whose level and band differ from those in the samples' volts (8 mV off, 20 % narrower or
// wider). On the unit a window of 4 samples with the full band recognised none of these frames; the test counts those
// that rule would miss here.
#[test]
fn an_auto_frame_fired_on_the_other_slope_off_its_trigger_point_is_not_drawn() {
    let m = auto_sweep_model();
    let (mut frames, mut missed) = (0, 0);
    for (level, band) in [(0.0, 0.06), (0.008, 0.048), (-0.008, 0.048), (0.008, 0.072), (-0.008, 0.072)] {
        for seed in 0..6 {
            for d in [-48isize, -12, 0, 12, 48] {
                let (mut f, _) = noisy_sine_fired(seed, 4, (false, true), (level, band));
                f.pre = (f.pre as isize + d) as usize;
                frames += 1;
                // 4 samples, the full band: the nearest armed crossing of the samples
                let s = EdgeSeek::new(0.0, 0.06, true, false, 31_250, 1);
                let full = oos_dsp::edges::near::edge_smooth_near(&f.ch[0], f.pre, s, |_| true).0;
                missed += usize::from(full.is_none_or(|t| (t - f.pre as f64).abs() > 4.0));
                assert!(left_out(&m, &f, &format!("{level} V {band} V seed {seed} {d} samples off")));
            }
        }
    }
    assert!(missed * 2 > frames, "the 4-sample rule missed {missed} of {frames}");
}

// Break it catches: a frame that fired on the set slope left out, with either slope set (a falling slope chosen by
// the user is decided as the rising one): the noisy sine of the set direction, fired by its comparator at its
// crossing (also with the comparator's level and band off the samples', and the trigger point up to 48 samples off),
// is drawn in Auto, Normal and Single; in Auto the one of the other direction, fired by the set comparator on noise,
// is left out (Normal and Single keep their smoothed gate, which glitches this narrow pass: the known gap of #1235).
#[test]
fn a_frame_fired_on_the_set_slope_is_drawn_with_either_slope_set() {
    for slope in [Slope::Rise, Slope::Fall] {
        let rising = slope == Slope::Rise;
        for mode in [TrigMode::Auto, TrigMode::Normal, TrigMode::Single] {
            let m = Model { slope, trig_mode: mode, ..auto_sweep_model() };
            for (level, band) in [(0.0, 0.06), (0.008, 0.048), (-0.008, 0.072)] {
                for seed in 0..4 {
                    for d in [-48isize, 0, 48] {
                        let what = format!("{slope:?} {mode:?} {level} V {band} V seed {seed} {d} off");
                        let (mut f, _) = noisy_sine_fired(seed, 4, (rising, rising), (level, band));
                        f.pre = (f.pre as isize + d) as usize;
                        assert!(!left_out(&m, &f, &what), "{what}: the set slope left out");
                        if mode != TrigMode::Auto {
                            continue;
                        }
                        let (mut f, _) = noisy_sine_fired(seed, 4, (!rising, rising), (level, band));
                        f.pre = (f.pre as isize + d) as usize;
                        assert!(left_out(&m, &f, &what), "{what}: the other slope drawn");
                    }
                }
            }
        }
    }
}

/// The frame of `sig` on CH1 (100,000 samples at 1.25 GSa/s, the hardware point at 50,000), read with the FPGA compression `k`:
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
        v + if i.is_multiple_of(2) { 0.1 } else { -0.1 }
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

// Break it catches: the Auto rule of a frame the hardware fired on (`wave::fired_point`) taken from the samples under a
// trigger type other than the edge (pulse, video, bus; `Model::trig_coupling` is DC for them all), whose hardware fires
// at the end of its own condition, not on a crossing of the level in a slope's direction: the noisy frames fired on
// the fall, read as the raw window of a deep record (only its near window counts under every type,
// `wave::trig_near_only`), left out under these types where their fall lies beyond the trigger point's column. The
// edge trigger leaves them out as before.
#[test]
fn an_auto_frame_of_another_trigger_type_keeps_the_timeout_rule() {
    let edge = auto_sweep_model();
    let col = (edge.time_per_div() as f64 * HDIV as f64 / 970.0 / (1.0 / 312.5e6)).floor() as usize;
    let deep = crate::board::policy::compress::MAX_DEPTH as usize + 1;
    let mut far = 0;
    for seed in 0..12 {
        let (f, after) = noisy_sine_fired_on_the_fall(seed, 4);
        if after <= col + 16 + oos_dsp::edges::near::NEAR_PAD {
            continue;
        }
        far += 1;
        let f = Frame { acq: (312.5e6, deep), ..f };
        assert!(crate::deepmeas::deep_raw_frame(&f));
        for ty in [TrigType::Edge, TrigType::Pulse, TrigType::Video, TrigType::Bus] {
            let m = Model { trig_type: ty, ..edge.clone() };
            let what = format!("{ty:?}, seed {seed}, {after} samples after the fall");
            let on_edge = ty == TrigType::Edge;
            assert!(crate::wave::trig_near_only(&m, &f), "{what}");
            assert_eq!(crate::wave::fired_point(&m, &f), on_edge.then_some(f.pre), "{what}");
            let src = &f.ch[0];
            let t = refine_edge(&m, &f, col, |e| oos_dsp::edges::near::edge_smooth_near(src, f.pre, e, |_| true));
            let mut ph = Phosphor::new(970, 448);
            draw_frame(&mut ph, &m, &f, None);
            let drawn = ph.map[0].iter().any(|&x| x > 0);
            assert_eq!((t.wrong, drawn), (on_edge, !on_edge), "{what}");
        }
    }
    assert!(far * 2 > 12, "{far} of 12 frames beyond the trigger point's column");
}

/// What the workers draw of frame `f` under `m` on a 970-column picture: whether they count it as triggered, whether
/// they drew it.
fn drawn(m: &Model, f: &Frame) -> (bool, bool) {
    let mut ph = Phosphor::new(970, 448);
    let t = draw_frame(&mut ph, m, f, None);
    (t, ph.map.iter().any(|map| map.iter().any(|&x| x > 0)))
}

// Break it catches: a frame fired on the other slope (`wave::other_slope`) drawn where the workers and the frame loop
// draw a frame from its screen record (`wave::draw_record`, `wave::to_record_drawn`) instead of its samples: the sparse
// path of fast time bases (5 ns/div, falling back to the record when it finds no edge) and High res (every time base),
// where the record path drew it at the hardware trigger point; the dense path leaves it out. And the verdict changing
// anything else there: a frame of the set slope, a frame of the Auto timeout and the record of the measurements
// (`to_record`) stay as they were.
#[test]
fn a_frame_fired_on_the_other_slope_is_not_drawn_from_its_record() {
    // 5 ns/div, one channel at 1.25 GSa/s read at the full rate: 62 samples on the screen, 15 columns a sample
    let fast = model(5e-9, false, false);
    assert_eq!(fast.trig_mode, TrigMode::Auto);
    let dt = 0.8e-9;
    let (len, pre) = (4000usize, 2000usize);
    let at = |sig: &dyn Fn(f64) -> f64| Frame {
        pre,
        dt,
        ch: std::array::from_fn(|c| if c == 0 { (0..len).map(|i| sig(i as f64) as f32).collect() } else { Vec::new() }),
        full_rate: true,
        ..Frame::default()
    };
    // 1 V edges through the level 3 samples after the hardware point, and a flat source away from it
    let fall = at(&|i| (-(i - pre as f64 - 3.0) / 8.0).clamp(-1.0, 1.0));
    let rise = at(&|i| ((i - pre as f64 - 3.0) / 8.0).clamp(-1.0, 1.0));
    let flat = at(&|_| 0.5);
    let window = fast.time_per_div() as f64 * HDIV as f64;
    let t_first = fast.delay as f64 - window / 2.0;
    let record = |m: &Model, f: &Frame| {
        let fr = Arc::new(f.clone());
        let rec = crate::wave::to_record(&fr, m, 3600, window, t_first);
        (rec, crate::wave::to_record_drawn(&fr, m, 3600, window, t_first))
    };
    for mode in [TrigMode::Auto, TrigMode::Normal] {
        for acq in [AcqMode::Normal, AcqMode::HiRes] {
            let m = Model { trig_mode: mode, acq, ..fast.clone() };
            let what = format!("{mode:?} {acq:?}");
            assert!(f64::from(fast.time_per_div()) * HDIV as f64 / 970.0 < dt / 2.0, "a sparse view");
            assert_eq!(crate::wave::edge_near(&fall, &m, 3600, window, t_first), None, "{what}");
            assert_eq!(drawn(&m, &fall), (false, false), "{what}: the fall drawn");
            let (rec, drawn_rec) = record(&m, &fall);
            assert!(drawn_rec.is_none() && !rec.triggered && rec.ch[0].iter().any(|y| y.is_finite()), "{what}");
            assert_eq!(drawn(&m, &rise), (true, true), "{what}: the rise");
            assert!(record(&m, &rise).1.is_some_and(|r| r.triggered), "{what}: the rise");
            if mode == TrigMode::Auto {
                assert_eq!(drawn(&m, &flat), (false, true), "{what}: the timeout");
                assert!(record(&m, &flat).1.is_some(), "{what}: the timeout");
            }
        }
    }
    // High res on a dense view (20 us/div): the noisy frames fired on the fall, left out by the record path where it
    // sees no edge of the set direction (its smoothing is its own, see above), as the dense path leaves them out
    let hires = Model { acq: AcqMode::HiRes, ..auto_sweep_model() };
    let window = hires.time_per_div() as f64 * HDIV as f64;
    let (mut frames, mut left) = (0, 0);
    for width in [4, 10] {
        for seed in 0..6 {
            let (f, _) = noisy_sine_fired_on_the_fall(seed, width);
            assert!(crate::wave::drawn_as_record(&f, &hires));
            frames += 1;
            let rec = crate::wave::to_record_drawn(&Arc::new(f.clone()), &hires, 3600, window, -window / 2.0);
            let (_, on) = drawn(&hires, &f);
            assert_eq!(on, rec.is_some(), "width {width} seed {seed}: the workers and the frame loop disagree");
            left += usize::from(!on);
        }
    }
    assert!(left * 2 > frames, "High res left out {left} of {frames}");
}
