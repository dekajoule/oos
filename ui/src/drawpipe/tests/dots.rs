// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Dots from the codes (draw-pipeline plan, step 7): the workers draw a Dots view from the read-out words
//! (`draw_frame_codes`, `fastdraw::deposit_dots_codes`) as they draw lines, without decoding the frame first, into the
//! batch's bands as lines (`bands::Bands::draw`); the pictures and trigger statistics stay those of the decoded frame
//! (`draw_frame`).

use super::*;
use std::sync::atomic::AtomicUsize;

/// A noisy sine (every sample on another row), a flat level with a small step (runs of one row), a square with noise
/// and a sine beyond the rails (clipped codes 0 and 65535), per frame `k` and channel `c`, in volts at 1 V/div.
/// A test signal: volts of point `i` of channel `c` in frame `k`.
type Signal = fn(usize, usize, usize) -> f64;

fn signals() -> [(&'static str, Signal); 4] {
    fn noise(k: usize, c: usize, i: usize) -> f64 {
        ((i * 7919 + k * 31 + c * 17) % 211) as f64 / 211.0 - 0.5
    }
    [
        ("noisy sine", |k, c, i| {
            let ph = (i as f64 + (k % 7) as f64 * 0.13) / 400.0 * (1.0 + c as f64 * 0.5);
            0.9 * (ph * std::f64::consts::TAU).sin() + 0.2 * noise(k, c, i)
        }),
        ("flat", |_k, c, i| 0.2 + if (i / 3000) % 2 == 0 { 0.0 } else { 0.01 } + c as f64 * 0.1),
        ("square", |k, c, i| {
            let x = i as f64 + 37.0 * k as f64 + 101.0 * c as f64;
            (if (x / 900.0).fract() < 0.5 { 1.2 } else { -1.2 }) + 0.03 * noise(k, c, i)
        }),
        ("clipped", |k, c, i| 6.0 * ((i as f64 + k as f64) / 300.0 + c as f64).sin()),
    ]
}

fn dots_model(tdiv: f64, mask: u32) -> Model {
    let mut m = model(tdiv, false, true);
    for c in 0..NCH {
        m.ch[c].on = mask & (1 << c) != 0;
    }
    m.meas = Vec::new();
    assert!(m.dots.yt());
    m
}

// Break it catches (step 7): a Dots view refused by the codes path (`codes_route`, decoding every frame first), or
// Dots from the read-out words that differ from Dots of the decoded frame: another lane of the group, a sample of the
// column before or after, the runs of a flat level, clipping, the trigger statistics, one, two and four channels, the
// bench's views (1 ch 200 ns and 1 us, 4 ch 1 us at Auto depth) and deep frames.
#[test]
fn dots_from_the_codes_equal_dots_of_the_decoded_frame() {
    let (w, h) = (970, 448);
    let mut cases = 0;
    for (mask, n, tdiv) in [
        (1u32, 2_512u32, 2e-7),
        (1, 12_512, 1e-6),
        (1, 100_000, 1e-5),
        (3, 12_512, 1e-6),
        (15, 3_128, 1e-6),
        (15, 30_000, 1e-5),
        (5, 25_000, 1e-5),
    ] {
        for (name, sig) in signals() {
            for (src, coup) in [(0usize, TrigCoup::Dc), (1, TrigCoup::Dc), (0, TrigCoup::Ac)] {
                let mut m = dots_model(tdiv, mask);
                (m.trig_src, m.trig_coup) = (src, coup);
                let (bytes, fb, s, p) = frames_of(mask, n, 4, &sig);
                let (mut a, mut b) = (Phosphor::new(w, h), Phosphor::new(w, h));
                let (mut sa, mut sb) = (([0u64; 4], (0.0, 0.0)), ([0u64; 4], (0.0, 0.0)));
                let (mut ta, mut tb) = (0, 0);
                for chunk in bytes.chunks_exact(fb) {
                    let f = crate::board::dho::hw::decode(chunk, &s, &p, 0);
                    ta += draw_frame(&mut a, &m, &f, Some(Stats { edges: &mut sa.0, off: &mut sa.1 })) as u32;
                    let mut g = Frame::default();
                    let lay = crate::board::dho::hw::codes_into(chunk, &s, &p, 0, &mut g).expect("raw frame");
                    let st = Some(Stats { edges: &mut sb.0, off: &mut sb.1 });
                    let t = draw_frame_codes(&mut b, &m, &g, chunk, &lay, st);
                    tb +=
                        t.unwrap_or_else(|| panic!("{name} mask {mask} n {n}: Dots refused by the codes path")) as u32;
                }
                let what = format!("{name} mask {mask} n {n} src {src} {coup:?}");
                assert_eq!((ta, sa.0), (tb, sb.0), "{what}");
                assert!(sa.1 == sb.1, "{what}: {:?} vs {:?}", sa.1, sb.1);
                assert!(a.map.iter().any(|map| any_count(map)), "{what}: nothing drawn");
                for c in 0..NCH {
                    assert!(a.map[c] == b.map[c], "{what}: CH{} differs", c + 1);
                }
                cases += 1;
            }
        }
    }
    assert_eq!(cases, 7 * 4 * 3);
}

// Break it catches (step 7): the workers decoding the frames of a Dots view (the gate this step lifts, small frames
// of the bench's views included), or their batch picture in Dots differing from `draw_frame` on every decoded frame.
#[test]
fn the_workers_draw_dots_from_the_codes_without_decoding() {
    let (w, h) = (970, 448);
    for (mask, n, tdiv) in [(1u32, 12_512u32, 1e-6), (15, 3_128, 1e-6), (1, 100_000, 1e-5), (15, 30_000, 1e-5)] {
        let m = dots_model(tdiv, mask);
        let (_, sig) = signals()[0];
        let (bytes, fb, s, p) = frames_of(mask, n, 9, &sig);
        let pipe = Pipe::start(2, false, fresh());
        pipe.set_view(Some(&m), w, h);
        let (cs, cp) = (s.clone(), p);
        let codes: CodesInto =
            Arc::new(move |c: &[u8], f: &mut Frame| crate::board::dho::hw::codes_into(c, &cs, &cp, 0, f));
        let decoded: &'static AtomicUsize = Box::leak(Box::default());
        let (ds, dp) = (s.clone(), p);
        let decode: DecodeInto = Arc::new(move |c: &[u8], f: &mut Frame| {
            decoded.fetch_add(1, Ordering::Relaxed);
            crate::board::dho::hw::decode_into(c, &ds, &dp, 0, f)
        });
        pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 9, 0, decode, Some(codes));
        settle(&pipe);
        let mut got = Phosphor::new(w, h);
        let (mut clear, mut edges, mut off) = (Renew::Keep, [0u64; 4], (0.0, 0.0));
        let n_got = pipe.merge(&mut got, None, &mut clear, &mut edges, &mut off);
        let (want, trig, wedges, woff, _) = reference(&bytes, fb, &s, &p, &m, w, h);
        let what = format!("mask {mask} n {n}");
        assert_eq!(decoded.load(Ordering::Relaxed), 0, "{what}: frames decoded");
        assert_eq!((n_got.frames, n_got.triggered, edges), (9, trig, wedges), "{what}");
        assert!((off.0 - woff.0).abs() <= 1e-9 * woff.0.abs().max(1.0) && off.1 == woff.1, "{what}");
        for c in 0..NCH {
            assert!(got.map[c] == want.map[c], "{what}: CH{} differs", c + 1);
        }
    }
}

// Timing guard (tools/perf-guard.sh): a worker frame of a Dots view drawn from the read-out words against decode + draw,
// at the bench's views (1 ch 200 ns and 1 us, 4 ch 1 us at Auto depth) and deep frames. A noisy signal (every sample on
// another row, the Dots of a live input) gains; flat, square and clipped signals of small frames, whose rows repeat,
// may cost up to a fifth more (host, 2026-12-08: noisy 0.61 to 0.89, the others 0.57 to 1.12).
#[test]
#[ignore]
fn perf_guard_dots_codes_per_frame() {
    let (w, h) = (970, 448);
    let (mut worst, mut noisy): (f64, f64) = (0.0, 0.0);
    for (name, sig) in signals() {
        for (mask, n, tdiv) in
            [(1u32, 2_512u32, 2e-7), (1, 12_512, 1e-6), (15, 3_128, 1e-6), (1, 100_000, 1e-5), (15, 30_000, 1e-5)]
        {
            let m = dots_model(tdiv, mask);
            let frames = (2_000_000 / (n as usize * 2 * hz::ratio(mask) as usize)).clamp(4, 100);
            let (bytes, fb, s, p) = frames_of(mask, n, frames, &sig);
            let (mut pa, mut pb) = (Phosphor::new(w, h), Phosphor::new(w, h));
            let (mut fa, mut fbm) = (Frame::default(), Frame::default());
            let (old, new) = crate::perfguard::best_pair(
                crate::perfguard::ROUNDS,
                1,
                || {
                    for chunk in bytes.chunks_exact(fb) {
                        crate::board::dho::hw::decode_into(chunk, &s, &p, 0, &mut fa);
                        std::hint::black_box(draw_frame(&mut pa, &m, &fa, None));
                    }
                },
                || {
                    for chunk in bytes.chunks_exact(fb) {
                        let lay = crate::board::dho::hw::codes_into(chunk, &s, &p, 0, &mut fbm).unwrap();
                        std::hint::black_box(draw_frame_codes(&mut pb, &m, &fbm, chunk, &lay, None).unwrap());
                    }
                },
            );
            let (old, new) = (old / frames as u32, new / frames as u32);
            let r = new.as_secs_f64() / old.as_secs_f64();
            worst = worst.max(r);
            if name == "noisy sine" {
                noisy = noisy.max(r);
            }
            println!(
                "dots {name} mask {mask:#x} {n} pt: decode + draw {old:?}/frame, from the codes {new:?}/frame (ratio {r:.2})"
            );
        }
    }
    assert!(noisy <= 0.92, "noisy Dots from the codes must be cheaper: worst ratio {noisy:.2}");
    assert!(worst <= 1.2, "Dots from the codes at most a fifth slower: worst ratio {worst:.2}");
}
