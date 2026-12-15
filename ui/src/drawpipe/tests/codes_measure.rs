// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The per-frame measurements of a frame the workers draw from its read-out words (draw-pipeline plan, step 8;
//! `measure::CodeSamples`): the software trigger and the statistics read from the codes equal those of the decoded
//! frame bit for bit, and a measurement view keeps the codes path.

use super::*;
use crate::drawpipe::measure::CodeSamples;
use crate::framestats::{fold_frame, fold_frame_in, folds_for, Folds, CHEAP};
use crate::model::WaveId;

/// Every cheap measurement on every channel of `mask`.
fn measured(tdiv: f64, mask: u32) -> Model {
    let mut m = model(tdiv, false, false);
    for c in 0..NCH {
        m.ch[c].on = mask & (1 << c) != 0;
    }
    m.meas = (0..NCH).filter(|c| mask & (1 << c) != 0).flat_map(|c| CHEAP.map(|k| (k, WaveId::Ch(c)))).collect();
    m
}

/// The statistics as bits, so a -0 or a last bit counts.
fn bits(folds: &Folds) -> Vec<((Meas, usize), [u64; 5])> {
    folds
        .iter()
        .map(|(k, f)| (*k, [f.n, f.sum.to_bits(), f.sumsq.to_bits(), f.min.to_bits(), f.max.to_bits()]))
        .collect()
}

// Break it catches (step 8): statistics or a software trigger point from the read-out words that differ from those of
// the decoded frame in any bit: the trigger's near window against the whole source (a fitting edge only in the wide
// search), the level of AC and LF-reject coupling from the words, the nearest-event fallback without a smoothed edge,
// the screen window moved by the delay and cut by the frame's end, interleaved channels, the sums of a window decoded
// in pieces (lanes, rest, extremes across pieces), the two-pass standard deviation of a DC level with little noise.
#[test]
fn measuring_from_the_codes_equals_measuring_the_decoded_frame() {
    let sine = |k: usize, c: usize, i: usize| {
        0.9 * (((i as f64 - 50_000.0 + (k % 7) as f64 * 0.13) / 400.0) * (1.0 + c as f64 * 0.5) * std::f64::consts::TAU)
            .sin()
    };
    let square = |k: usize, c: usize, i: usize| {
        let x = i as f64 + 37.0 * k as f64 + 101.0 * c as f64;
        (if (x / 9_000.0).fract() < 0.5 { 1.2 } else { -1.2 }) + 0.03 * ((i * 7919 + k * 31) % 101) as f64 / 101.0
    };
    let flat = |_k: usize, c: usize, i: usize| 0.2 + 0.001 * (i % 3) as f64 + c as f64 * 0.1;
    let dc = |k: usize, c: usize, i: usize| -1.5 + c as f64 * 0.5 + 0.0004 * ((i * 7919 + k * 31) % 13) as f64;
    let (mut counted, mut frames, mut pieces) = (0, 0, 0);
    for (mask, n, tdiv) in
        [(1u32, 100_000u32, 1e-5), (1, 12_512, 1e-6), (3, 70_312, 1e-5), (15, 30_000, 1e-5), (5, 25_000, 1e-5)]
    {
        for (name, sig) in
            [("sine", &sine as &dyn Fn(usize, usize, usize) -> f64), ("square", &square), ("flat", &flat), ("dc", &dc)]
        {
            let (bytes, fb, s, p) = frames_of(mask, n, 4, sig);
            for (src, coup, slope, delay) in [
                (0usize, TrigCoup::Dc, Slope::Rise, 0.0),
                (1, TrigCoup::Dc, Slope::Fall, 0.0),
                (0, TrigCoup::Ac, Slope::Rise, 0.0),
                (0, TrigCoup::LfReject, Slope::Either, 0.0),
                (0, TrigCoup::Dc, Slope::Rise, 3.0),
                (0, TrigCoup::Dc, Slope::Fall, -2.5),
            ] {
                let mut m = measured(tdiv, mask);
                (m.trig_src, m.trig_coup, m.slope, m.delay) = (src, coup, slope, (delay * tdiv) as f32);
                let what = format!("{} mask {} n {} src {} {:?} {:?} delay {}", name, mask, n, src, coup, slope, delay);
                for chunk in bytes.chunks_exact(fb) {
                    let f = crate::board::dho::hw::decode(chunk, &s, &p, 0);
                    let mut g = Frame::default();
                    let lay = crate::board::dho::hw::codes_into(chunk, &s, &p, 0, &mut g).expect("raw frame");
                    let cs = CodeSamples { bytes: chunk, lay: &lay };
                    let window = m.time_per_div() as f64 * HDIV as f64;
                    let t_first = m.delay as f64 - window / 2.0;
                    let (a, b) = (
                        crate::wave::trigger_point(&f, &m, 3600, window, t_first),
                        crate::wave::trigger_point_in(&g, &cs, &m, 3600, window, t_first),
                    );
                    assert_eq!(a.map(f64::to_bits), b.map(f64::to_bits), "{}: trigger point", what);
                    let (mut fa, mut fc) = (folds_for(&m), folds_for(&m));
                    let (ca, cc) = (fold_frame(&f, &m, &mut fa), fold_frame_in(&g, &cs, &m, &mut fc));
                    assert_eq!((ca, bits(&fa)), (cc, bits(&fc)), "{}", what);
                    counted += ca as usize;
                    frames += 1;
                    pieces += (n as f64 >= 2.0 * 4096.0 && ca) as usize;
                }
            }
        }
    }
    assert!(
        counted * 10 > frames * 8 && pieces > 100,
        "{} of {} frames counted, {} in pieces",
        counted,
        frames,
        pieces
    );
}

// Break it catches: the codes path's edge search (`CodeSamples::edge_smooth_near`) dropping the nearest edge of either
// direction, so that a full-rate DC frame whose only crossing near the hardware point has the other slope is measured
// from the codes as triggered (drawn mirrored) while the decoded frame has no trigger; or the wide confirmation of
// `wave::other_slope` (the whole source decoded) taking another edge than on the decoded frame.
#[test]
fn a_full_rate_frame_of_the_other_slope_has_no_trigger_from_the_codes() {
    let pre = 50_000usize;
    // a fall 3 samples after the hardware point; with `rise` a rise 20,000 samples later too
    let step = |rise: bool| {
        move |_k: usize, _c: usize, i: usize| {
            if i < pre + 3 || rise && i >= pre + 20_000 {
                1.0
            } else {
                -1.0
            }
        }
    };
    for (rise, mode, slope, want) in [
        (false, TrigMode::Normal, Slope::Rise, None),
        (false, TrigMode::Auto, Slope::Rise, None),
        (false, TrigMode::Normal, Slope::Fall, Some(pre + 3)),
        // the set slope within half a screen: not the other slope, the hardware point stands (Normal)
        (true, TrigMode::Normal, Slope::Rise, Some(pre)),
    ] {
        let (bytes, _, s, p) = frames_of(1, 2 * pre as u32, 1, &step(rise));
        let mut m = measured(1e-5, 1);
        (m.trig_coup, m.trig_mode, m.slope) = (TrigCoup::Dc, mode, slope);
        let f = crate::board::dho::hw::decode(&bytes, &s, &p, 0);
        let mut g = Frame::default();
        let lay = crate::board::dho::hw::codes_into(&bytes, &s, &p, 0, &mut g).expect("raw frame");
        assert!(f.full_rate && g.full_rate);
        let cs = CodeSamples { bytes: &bytes, lay: &lay };
        let window = m.time_per_div() as f64 * HDIV as f64;
        let t_first = m.delay as f64 - window / 2.0;
        let a = crate::wave::trigger_point(&f, &m, 3600, window, t_first);
        let b = crate::wave::trigger_point_in(&g, &cs, &m, 3600, window, t_first);
        let what = format!("rise far {rise} {mode:?} {slope:?}");
        assert_eq!(a.map(f64::to_bits), b.map(f64::to_bits), "{what}: decoded {a:?}, codes {b:?}");
        match want {
            None => assert_eq!(b, None, "{what}"),
            Some(t) => assert!(b.is_some_and(|b| (b - t as f64).abs() <= 1.5), "{what}: {b:?}"),
        }
    }
}

// Break it catches: the protocol trigger on a Peak detect frame measured from the read-out words reading other
// samples than the decoded frame: the words' window (`CodeSamples::window`) decoded at other points, or the means of
// neighbours (`trig::pair_means`, the Bus trigger's reading of points in turn) left out or taken twice on that path.
#[test]
fn a_bus_trigger_on_a_peak_frame_from_the_codes_equals_the_decoded_frame() {
    let (mut m, peak, dt) = crate::trig::peak_tests::lin_in_peak_detect();
    (m.trig_type, m.trig_src, m.trig_bus, m.trig_bus_val) = (TrigType::Bus, 0, BusWhat::Data, 0x30);
    let n = peak.len();
    let (bytes, _, s, mut p) = frames_of(1, n as u32, 1, &|_, _, i| f64::from(peak[i]));
    // the points of a Peak detect record 0.4 us apart, below the scope's rate
    p.rate = (1.0 / dt).round() as u64;
    let f = crate::board::dho::hw::decode(&bytes, &s, &p, 0);
    let mut g = Frame::default();
    let lay = crate::board::dho::hw::codes_into(&bytes, &s, &p, 0, &mut g).expect("raw frame");
    let cs = CodeSamples { bytes: &bytes, lay: &lay };
    // the decoder's threshold between the levels of the line as the board decodes them
    let (lo, hi) = f.ch[0].iter().fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
    m.dec_thr = (lo + hi) / 2.0;
    let (window, t_first) = (n as f64 * f.dt, -(f.pre as f64) * f.dt);
    let at = |m: &Model| {
        let a = crate::wave::trigger_point(&f, m, 3600, window, t_first);
        let b = crate::wave::trigger_point_in(&g, &cs, m, 3600, window, t_first);
        assert_eq!(a.map(f64::to_bits), b.map(f64::to_bits), "{:?}: decoded {a:?}, codes {b:?}", m.acq);
        b
    };
    assert_eq!(at(&m), None, "as samples, no byte of the frame is read");
    m.acq = AcqMode::Peak;
    assert!((g.dt - dt).abs() < 1e-12 && (f.dt - dt).abs() < 1e-12, "both read at the Peak detect points' rate");
    assert!(at(&m).is_some(), "by the means of neighbours the data byte 0x30 is found");
}

// Break it catches (#1193): a trigger type with a time condition measured from the read-out words in another part of
// the record than on the decoded frame: the offset of the search window into the words (`CodeSamples::window`) left
// out, taken twice or counted from the other end. The window of `trigger_point_in` begins well after sample 0 here
// (the hardware point in the middle of 100,000 points, a span of a few ms at 2.5 MSa/s), and the event is only near
// the hardware point, so a window read from another place finds none.
#[test]
fn a_pulse_runt_or_slope_trigger_from_the_codes_reads_the_window_where_the_decoded_frame_does() {
    let (n, at) = (100_000usize, 200usize);
    let pre = n / 2;
    // CH1 at -1 V, with near the hardware point: a 4 us pulse to +1 V, a runt to 0 V, a rise to +1 V in 8 us
    let pulse = |_k: usize, _c: usize, i: usize| if (pre + at..pre + at + 10).contains(&i) { 1.0 } else { -1.0 };
    let runt = |_k: usize, _c: usize, i: usize| if (pre + at..pre + at + 10).contains(&i) { 0.0 } else { -1.0 };
    let rise = |_k: usize, _c: usize, i: usize| (-1.0 + (i as f64 - (pre + at) as f64) / 10.0).clamp(-1.0, 1.0);
    for (ty, sig, (level, level2), want) in [
        (TrigType::Pulse, &pulse as &dyn Fn(usize, usize, usize) -> f64, (0.0, 0.0), pre + at + 10),
        (TrigType::Runt, &runt, (0.5, -0.5), pre + at + 10),
        (TrigType::Slope, &rise, (0.5, -0.5), pre + at + 15),
    ] {
        let (bytes, _, s, mut p) = frames_of(1, n as u32, 1, sig);
        p.rate = 2_500_000;
        let mut m = measured(1e-5, 1);
        (m.trig_type, m.trig_src, m.trig_pol, m.slope) = (ty, 0, Pol::Pos, Slope::Rise);
        (m.trig_level, m.trig_level2, m.trig_when, m.trig_t1) = (level, level2, WhenKind::Lt, 20e-6);
        let f = crate::board::dho::hw::decode(&bytes, &s, &p, 0);
        let mut g = Frame::default();
        let lay = crate::board::dho::hw::codes_into(&bytes, &s, &p, 0, &mut g).expect("raw frame");
        let cs = CodeSamples { bytes: &bytes, lay: &lay };
        assert_eq!((f.pre, g.pre, f.dt.to_bits()), (pre, pre, g.dt.to_bits()), "{ty:?}");
        // the search window of `trigger_point_in` begins after sample 0, past the whole span of the type
        let near = (n / 10).max(2000);
        let span = (crate::trig::span(&m) / f.dt).ceil() as usize;
        assert!(pre > near + span + 10_000, "{ty:?}: the window begins at {}", pre - near - span);
        let (window, t_first) = (n as f64 * f.dt, -(pre as f64) * f.dt);
        let a = crate::wave::trigger_point(&f, &m, 3600, window, t_first);
        let b = crate::wave::trigger_point_in(&g, &cs, &m, 3600, window, t_first);
        assert_eq!(a.map(f64::to_bits), b.map(f64::to_bits), "{ty:?}: decoded {a:?}, codes {b:?}");
        assert!(b.is_some_and(|b| (b - want as f64).abs() <= 2.0), "{ty:?}: {b:?}, the event ends at {want}");
    }
}

// Break it catches (step 8): a measurement view turning the workers' codes path off again (every frame decoded), or
// statistics of a frame drawn from its codes that differ from the decoded frame's, leave frames out or count them
// twice. The decode given to the pipe adds 1 V to every sample: a frame measured from it would show.
#[test]
fn a_measurement_view_keeps_the_codes_path() {
    let (w, h) = (970, 448);
    let sig = |k: usize, c: usize, i: usize| {
        0.9 * (((i as f64 + (k % 7) as f64 * 0.13 - 35_000.0) / 400.0) * (1.0 + c as f64 * 0.5) * std::f64::consts::TAU)
            .sin()
            + if k.is_multiple_of(5) { 0.05 } else { 0.0 }
    };
    for (mask, n) in [(1u32, 100_000u32), (3, 70_312)] {
        let m = measured(1e-5, mask);
        let (bytes, fb, s, p) = frames_of(mask, n, 9, &sig);
        assert!(fb >= CODES_MIN_BYTES);
        let c = fresh();
        let pipe = Pipe::start(0, false, c);
        pipe.set_view(Some(&m), w, h);
        let (cs, cp) = (s.clone(), p);
        let codes: CodesInto =
            Arc::new(move |c: &[u8], f: &mut Frame| crate::board::dho::hw::codes_into(c, &cs, &cp, 0, f));
        let (ds, dp) = (s.clone(), p);
        let off_by_a_volt: DecodeInto = Arc::new(move |c: &[u8], f: &mut Frame| {
            crate::board::dho::hw::decode_into(c, &ds, &dp, 0, f);
            f.ch.iter_mut().flatten().for_each(|x| *x += 1.0);
        });
        let b = pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 9, 0, off_by_a_volt, Some(codes));
        let mut hp = Helper::default();
        while pipe.help(&mut hp) {}
        pipe.help_done(&mut hp);
        drop(b);
        let mut got = Phosphor::new(w, h);
        let (mut clear, mut edges, mut off) = (Renew::Keep, [0u64; 4], (0.0, 0.0));
        let (d, _) = merge_all(&pipe, &mut got, &mut clear, &mut edges, &mut off);
        let (want, trig, wedges, _, folds) = reference(&bytes, fb, &s, &p, &m, w, h);
        assert_eq!((d.frames, d.triggered, edges), (9, trig, wedges), "mask {}", mask);
        // one drawer, the frames in order: the same sums as the reference's
        assert_eq!(bits(&d.folds), bits(&folds), "mask {}", mask);
        assert!(folds.iter().all(|x| x.1.n == 9), "mask {}: {:?}", mask, folds);
        assert_eq!(c.measured.load(Ordering::Relaxed), 9);
        for ch in 0..NCH {
            assert!(got.map[ch] == want.map[ch], "mask {}: CH{} differs", mask, ch + 1);
        }
    }
}

// Timing guard (tools/perf-guard.sh): a worker frame with measurements drawn and measured from its read-out words
// against decode + draw + measure (the path a measurement view took before step 8), the measurements on CH1 only and on
// every channel. Host (M3): 0.95 to 1.10 of the decoded frame; the statistics' f64 sums take most of the time on both
// paths. Guarded at 1.25, as the other per-frame guards.
#[test]
#[ignore]
fn perf_guard_measured_codes_per_frame() {
    let (w, h) = (970, 448);
    let sig = |k: usize, c: usize, i: usize| {
        0.9 * (((i as f64 + (k % 7) as f64 * 0.13) / 400.0) * (1.0 + c as f64 * 0.5) * std::f64::consts::TAU).sin()
    };
    let mut worst: f64 = 0.0;
    for (mask, n) in [(1u32, 100_000u32), (3, 70_312), (5, 50_000)] {
        for every in [false, true] {
            let mut m = measured(1e-5, mask);
            if !every {
                m.meas.retain(|x| x.1 == WaveId::Ch(0) && matches!(x.0, Meas::Vpp | Meas::Vavg | Meas::Vrms));
            }
            let (bytes, fb, s, p) = frames_of(mask, n, 8, &sig);
            let time = |codes: bool| {
                let mut best = f64::MAX;
                let mut ph = Phosphor::new(w, h);
                let mut f = Frame::default();
                for _ in 0..7 {
                    let mut folds = folds_for(&m);
                    let t0 = std::time::Instant::now();
                    for chunk in bytes.chunks_exact(fb) {
                        if codes {
                            let lay = crate::board::dho::hw::codes_into(chunk, &s, &p, 0, &mut f).unwrap();
                            draw_frame_codes(&mut ph, &m, &f, chunk, &lay, None).unwrap();
                            fold_frame_in(&f, &CodeSamples { bytes: chunk, lay: &lay }, &m, &mut folds);
                        } else {
                            crate::board::dho::hw::decode_into(chunk, &s, &p, 0, &mut f);
                            draw_frame(&mut ph, &m, &f, None);
                            fold_frame(&f, &m, &mut folds);
                        }
                    }
                    best = best.min(t0.elapsed().as_secs_f64() / 8.0);
                    assert!(folds.iter().all(|x| x.1.n == 8));
                }
                best
            };
            let (dec_us, codes_us) = (time(false) * 1e6, time(true) * 1e6);
            let r = codes_us / dec_us;
            println!(
                "mask {} n {} every channel {}: decoded {:.1} us, codes {:.1} us ({:.2})",
                mask, n, every, dec_us, codes_us, r
            );
            worst = worst.max(r);
        }
    }
    assert!(worst <= 1.25, "measuring from the words costs {:.2}x the decoded frame", worst);
}
