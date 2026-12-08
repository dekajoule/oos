// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The software Average folded from the read-out words (`average_codes`, draw-pipeline plan step 10) against folding
//! the decoded frame (`average_frame`), and through the workers with and without the board's view of the words.

use super::*;
use crate::drawpipe::average::Run;
use crate::drawpipe::average_codes::{fold, MIN_PER_POINT, ROUTE};

/// A noisy signal per frame `k`, channel `c`, sample `i` of `n`: a pulse on CH1 with both edges near the trigger point
/// (moved a little each frame), sines on the others, every fifth frame flat (no edge), every seventh noisier.
fn signal(n: usize) -> impl Fn(usize, usize, usize) -> f64 {
    move |k, c, i| {
        let mut h = (k as u64 * 1_000_003 + c as u64 * 7_919 + i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        h ^= h >> 29;
        let noise = ((h >> 40) as f64 / (1u64 << 24) as f64 - 0.5) * if k % 7 == 6 { 0.8 } else { 0.1 };
        let t = (i as f64 - n as f64 / 2.0 + (k % 9) as f64 * 0.37) / (n as f64 / 7.0);
        let v = match c {
            _ if k % 5 == 4 => 0.3,
            // a pulse around the trigger point: its rising edge before, its falling edge nearer after it
            0 => {
                if !(0.005..0.99).contains(&t.rem_euclid(1.0)) {
                    0.8
                } else {
                    -0.6
                }
            }
            c => 0.7 * (t * std::f64::consts::TAU * (c as f64 + 0.5)).sin() + 0.1 * c as f64,
        };
        v + noise
    }
}

/// The two runs of frames `bytes` (`fb` each, the last `cut` bytes of each left off) under `m`: from the words and from
/// the decoded frames. Also the frames each way of `fold` took (`ROUTE`).
fn both(bytes: &[u8], fb: usize, cut: usize, s: &Settings, p: &hz::Params, m: &Model) -> (Run, Run, [usize; 2]) {
    let (mut from_codes, mut decoded) = (Run::new(0, m.avg_count, 0), Run::new(0, m.avg_count, 0));
    let (mut fa, mut fd) = (Frame::default(), Frame::default());
    ROUTE.with(|r| r.set([0; 2]));
    // a frame one word short is read from bytes off the word alignment (`Codes::words` None)
    let mut odd = vec![0u8; fb + 1];
    for chunk in bytes.chunks_exact(fb) {
        let chunk = &chunk[..fb - cut];
        odd[1..=chunk.len()].copy_from_slice(chunk);
        let words = if cut == 0 { chunk } else { &odd[1..=chunk.len()] };
        let lay = crate::board::dho::hw::codes_into(words, s, p, 0, &mut fa).expect("a raw frame");
        assert_eq!(lay.channel(words, 0).words.is_some(), cut == 0 && cfg!(target_endian = "little"));
        if !fold(&mut from_codes, &fa, m, words, &lay) {
            crate::board::dho::hw::decode_into(chunk, s, p, 0, &mut fa);
            super::average_frame(&mut from_codes, &mut fa, m);
        }
        crate::board::dho::hw::decode_into(chunk, s, p, 0, &mut fd);
        super::average_frame(&mut decoded, &mut fd, m);
    }
    (from_codes, decoded, ROUTE.with(|r| r.get()))
}

/// Whether two runs are the same in every bit: frames, triggered frames, and the average they make from no average
/// (their first records) and from one.
fn same_runs(a: &[Run], b: &[Run]) -> Result<(), String> {
    if a.len() != b.len() {
        return Err(format!("{} runs vs {}", a.len(), b.len()));
    }
    for (x, y) in a.iter().zip(b) {
        if (x.seq, x.frames, x.triggered) != (y.seq, y.frames, y.triggered) {
            let (p, q) = ((x.seq, x.frames, x.triggered), (y.seq, y.frames, y.triggered));
            return Err(format!("(seq, frames, triggered) {p:?} vs {q:?}"));
        }
    }
    for start in [f32::NAN, 0.25] {
        let s: [Vec<f32>; NCH] = std::array::from_fn(|c| vec![start + 0.1 * c as f32; 3600]);
        let (mut p, mut q) = (s.clone(), s);
        a.iter().for_each(|r| r.apply(&mut p));
        b.iter().for_each(|r| r.apply(&mut q));
        for c in 0..NCH {
            if let Some(k) = (0..3600).find(|&k| p[c][k].to_bits() != q[c][k].to_bits()) {
                return Err(format!("from {start}: CH{} point {k}: {} vs {}", c + 1, p[c][k], q[c][k]));
            }
        }
    }
    Ok(())
}

// Break it catches: an Average run folded from the read-out words that differs in any bit from the run of the decoded
// frame (`average_frame`): another trigger point (level, mean of AC and LF-reject coupling, hysteresis, slope, the
// window the edge may lie in, the near search, the hardware point on a filtered path without an edge), other places or
// interpolation, another length of a channel, a channel left out, or a frame the codes route cannot fold (no edge on
// DC, another trigger, a sparse frame, the trigger source not read out) folded other than by `average_frame`.
#[test]
fn an_average_run_from_the_codes_equals_the_run_of_the_decoded_frame() {
    // (channels, points a frame, time base): dense with 1, 2 and 4 channels from 8.7 to 347 samples a point (from the
    // words), a frame little longer than the screen (the edges that may move it), 3.5 and 0.9 a point (decoded:
    // `MIN_PER_POINT`), sparse (not linear: the record route), CH1 not read out
    let views = [
        (0x1u32, 64_000u32, 5e-6),
        (0x1, 62_600, 5e-6),
        (0x3, 64_000, 1e-5),
        (0x5, 64_000, 1e-5),
        (0xf, 25_000, 1e-5),
        (0x1, 1_000_000, 1e-4),
        (0x1, 12_512, 1e-6),
        (0xf, 3_520, 1e-6),
        (0x1, 128, 5e-9),
        (0x2, 62_512, 5e-6),
    ];
    let mut routes = [0usize; 2];
    for (mask, n, tdiv) in views {
        let (bytes, fb, mut s, p) = frames_of(mask, n, 10, &signal(n as usize));
        // another scale and offset a channel; CH3 upside down (a negative scale)
        for (c, k) in s.ch.iter_mut().enumerate() {
            (k.scale, k.offset) = ([1.0, 0.5, -0.8, 2.0][c], [0.0, 0.05, -0.1, 0.2][c]);
        }
        let mut m = model(tdiv, false, false);
        for c in 0..NCH {
            m.ch[c].on = true;
        }
        m.ch[1].vscale = VSCALES.iter().position(|&v| (v - 0.2).abs() < 1e-6).unwrap();
        (m.acq, m.avg_count) = (AcqMode::Average, 16);
        // samples a point
        let per = m.time_per_div() as f64 * HDIV as f64 / 3600.0 * p.rate as f64;
        let triggers = [
            (TrigType::Edge, 0, Slope::Rise, TrigCoup::Dc, 0.1, 0.0),
            (TrigType::Edge, 0, Slope::Fall, TrigCoup::Dc, 0.0, 2e-7),
            (TrigType::Edge, 0, Slope::Either, TrigCoup::Ac, 0.05, 0.0),
            (TrigType::Edge, 0, Slope::Either, TrigCoup::Dc, 0.1, 0.0),
            // a slow sine at 0.2 V/div: a small hysteresis, the noise crossing the level again
            (TrigType::Edge, 1, Slope::Rise, TrigCoup::Dc, 0.2, 0.0),
            (TrigType::Edge, 0, Slope::Rise, TrigCoup::LfReject, -0.2, -1e-7),
            (TrigType::Edge, 0, Slope::Rise, TrigCoup::HfReject, 0.0, 0.0),
            (TrigType::Edge, 2, Slope::Fall, TrigCoup::Dc, 0.1, 0.0),
            // no edge at that level: the near search cannot decide, `average_frame` folds the frame
            (TrigType::Edge, 0, Slope::Rise, TrigCoup::Dc, 3.0, 0.0),
            (TrigType::Edge, 0, Slope::Rise, TrigCoup::Ac, 3.0, 0.0),
            (TrigType::Pulse, 0, Slope::Rise, TrigCoup::Dc, 0.1, 0.0),
        ];
        for (ty, src, slope, coup, level, delay) in triggers {
            (m.trig_type, m.trig_src, m.slope, m.trig_coup, m.trig_level, m.delay) =
                (ty, src, slope, coup, level, delay);
            // whole groups, and one word short: the last channel of the group one sample shorter (and unaligned)
            for cut in [0, 2] {
                let (a, b, route) = both(&bytes, fb, cut, &s, &p, &m);
                let case = format!(
                    "mask {mask:#x} {n} pt {tdiv} s/div {ty:?} CH{} {slope:?} {coup:?} {level} V cut {cut}",
                    src + 1
                );
                same_runs(&[a], &[b]).unwrap_or_else(|e| panic!("{case}: {e}"));
                // a dense view, its screen in the middle of a frame with room, an edge at the level: every frame but
                // the flat ones from the words (with AC and LF-reject coupling the pulse's low part lies inside the
                // hysteresis around the mean, and the near search does not decide)
                if per >= MIN_PER_POINT
                    && n != 62_600
                    && mask & 1 != 0
                    && level < 1.0
                    && delay == 0.0
                    && ty == TrigType::Edge
                    && src == 0
                    && !matches!(coup, TrigCoup::Ac | TrigCoup::LfReject)
                {
                    assert_eq!(route[0], 8, "{case}");
                }
                routes = std::array::from_fn(|i| routes[i] + route[i]);
            }
        }
    }
    // both ways of `fold` were taken
    assert!(routes.iter().all(|&n| n > 0), "{routes:?}");
}

// Break it catches: the workers folding the Average from the words where the board has a view of them other than they
// fold the decoded frames (the call in `average_range`), a run lost or out of order, or the words not used at all.
#[test]
fn the_workers_fold_the_same_average_runs_from_the_words() {
    for (two, memsel, tdiv) in [(false, 62_512u32, 5e-6), (true, 62_500, 1e-5)] {
        let (bytes, fb, s, p) = batch(2 * AVG_CLAIM + 3, memsel, two);
        let mut m = model(tdiv, two, false);
        (m.acq, m.avg_count) = (AcqMode::Average, 16);
        let runs = |codes: Option<CodesInto>| {
            let pipe = Pipe::start(0, false, fresh());
            pipe.set_view(Some(&m), 970, 448);
            let (tx, rx) = sync_channel(1);
            let frames = bytes.len() / fb;
            tx.send(pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 1, frames, 0, dec(&s, &p), codes)).unwrap();
            drop(tx);
            ROUTE.with(|r| r.set([0; 2]));
            work(rx, &pipe.view, &pipe.mail, &pipe.cost, 0);
            (pipe.take_average(), ROUTE.with(|r| r.get()))
        };
        let (cs, cp) = (s.clone(), p);
        let codes: CodesInto =
            Arc::new(move |c: &[u8], f: &mut Frame| crate::board::dho::hw::codes_into(c, &cs, &cp, 0, f));
        let ((from_codes, route), (decoded, none)) = (runs(Some(codes)), runs(None));
        assert_eq!(from_codes.len(), 3, "runs of {AVG_CLAIM}");
        assert_eq!((route[0] + route[1], none), (2 * AVG_CLAIM + 2, [0; 2]), "every frame from the words");
        assert!(route[0] > 0, "{route:?}");
        same_runs(&from_codes, &decoded).unwrap_or_else(|e| panic!("two {two} {memsel}: {e}"));
    }
}

// Timing guard (tools/perf-guard.sh): a frame of the software Average folded from the read-out words against decode +
// fold (`average_frame`), at the bench's Auto depths and deeper.
#[test]
#[ignore]
fn perf_guard_average_from_the_codes() {
    let mut worst: f64 = 0.0;
    let views = [
        (0x1u32, 6_256u32, 5e-7),
        (0x1, 12_512, 1e-6),
        (0x3, 12_512, 2e-6),
        (0xf, 17_600, 5e-6),
        (0x1, 25_024, 2e-6),
        (0x3, 31_264, 5e-6),
        (0xf, 31_264, 1e-5),
        (0x3, 62_500, 1e-5),
        (0x1, 1_000_000, 1e-4),
        (0xf, 250_000, 5e-5),
    ];
    for (mask, n, tdiv) in views {
        let mut m = model(tdiv, false, false);
        for c in 0..NCH {
            m.ch[c].on = mask & (1 << c) != 0;
        }
        (m.acq, m.avg_count, m.trig_level) = (AcqMode::Average, 16, 0.1);
        let frames = (4_000_000 / (n as usize * 2 * hz::ratio(mask) as usize)).clamp(4, 64);
        // triggered frames, each with a rising edge at the hardware point (a square on CH1; no flat or noisy frames):
        // the codes route
        let sig = signal(n as usize);
        let square = |k: usize, c: usize, i: usize| match c {
            0 => {
                let t = (i as f64 - n as f64 / 2.0 + (k % 4) as f64 * 0.37) / (n as f64 / 7.0);
                if t.rem_euclid(1.0) < 0.5 {
                    0.7
                } else {
                    -0.7
                }
            }
            c => sig(k % 4, c, i),
        };
        let (bytes, fb, s, p) = frames_of(mask, n, frames, &square);
        let (mut fa, mut fd) = (Frame::default(), Frame::default());
        let (mut ra, mut rd) = (Run::new(0, 16, 0), Run::new(0, 16, 0));
        let (old, new) = crate::perfguard::best_pair(
            crate::perfguard::ROUNDS,
            1,
            || {
                for chunk in bytes.chunks_exact(fb) {
                    crate::board::dho::hw::decode_into(chunk, &s, &p, 0, &mut fd);
                    super::average_frame(&mut rd, &mut fd, &m);
                }
            },
            || {
                for chunk in bytes.chunks_exact(fb) {
                    let lay = crate::board::dho::hw::codes_into(chunk, &s, &p, 0, &mut fa).unwrap();
                    if !fold(&mut ra, &fa, &m, chunk, &lay) {
                        crate::board::dho::hw::decode_into(chunk, &s, &p, 0, &mut fa);
                        super::average_frame(&mut ra, &mut fa, &m);
                    }
                }
            },
        );
        let (old, new) = (old / frames as u32, new / frames as u32);
        let r = new.as_secs_f64() / old.as_secs_f64();
        let per = m.time_per_div() as f64 * HDIV as f64 / 3600.0 * p.rate as f64;
        if per >= MIN_PER_POINT {
            worst = worst.max(r);
        }
        println!(
            "average mask {mask:#x} {n} pt, {per:.1} a point: decode + fold {old:?}/frame, \
             from the codes {new:?}/frame (ratio {r:.2})"
        );
    }
    assert!(worst <= 0.9, "folding from the codes must be cheaper: worst ratio {worst:.2}");
}
