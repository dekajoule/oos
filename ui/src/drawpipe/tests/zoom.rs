// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The zoom picture from the codes (draw-pipeline plan, step 9): with the zoom on, the workers draw a frame's zoom
//! picture from its read-out words as they draw the main picture (`draw_frame_codes` under the zoom's model), lines
//! into the batch's zoom bands, Dots into the drawer's own set, without decoding the frame; the pictures stay those
//! of the decoded frame (`draw_frame` under each model). A sparse zoom (more than half a column a sample) still
//! decodes the frame for both pictures.

use super::*;
use std::sync::atomic::AtomicUsize;

/// The zoom picture's model of `m` (`Ui::zoom_draw_model`): time base `zdiv`, the delay `zdelay`, no fine time base.
pub(super) fn zoom_of(m: &Model, zdiv: f64, zdelay: f64) -> Model {
    let mut z = m.clone();
    z.tscale = tscales().iter().position(|&t| (t as f64 - zdiv).abs() < zdiv * 1e-3).unwrap();
    (z.tfine, z.delay, z.zoom) = (1.0, zdelay as f32, false);
    z
}

/// A test signal: volts of point `i` of channel `c` in frame `k`.
type Signal = fn(usize, usize, usize) -> f64;

/// A noisy sine per frame `k` and channel `c` (every sample on another row), and one beyond the rails (clipped codes).
fn signals() -> [(&'static str, Signal); 2] {
    [
        ("noisy sine", |k, c, i| {
            let ph = (i as f64 + (k % 7) as f64 * 0.13) / 400.0 * (1.0 + c as f64 * 0.5);
            0.9 * (ph * std::f64::consts::TAU).sin() + 0.1 * (((i * 7919 + k * 31 + c * 17) % 211) as f64 / 211.0 - 0.5)
        }),
        ("clipped", |k, c, i| 6.0 * ((i as f64 + k as f64) / 300.0 + c as f64).sin()),
    ]
}

/// The main view: 1 us/div or 10 us/div, channels `mask`, lines or `dots`, no measurements (the codes route).
pub(super) fn view(tdiv: f64, mask: u32, dots: bool) -> Model {
    let mut m = model(tdiv, false, dots);
    for c in 0..NCH {
        m.ch[c].on = mask & (1 << c) != 0;
    }
    m.meas = Vec::new();
    m
}

/// The zoom windows of a record `half` seconds each side of its trigger: integer and fractional zoom factors, the
/// window at both ends of the record (partly outside it) and inside it at a delay of no whole sample.
fn windows(half: f64) -> [(f64, f64); 5] {
    [(1e-6, 0.0), (2e-6, -0.95 * half), (5e-7, 0.9 * half), (2e-7, 0.3123 * half), (1e-7, 0.0)]
}

// Break it catches (step 9): a dense zoom refused by the codes path (the frame decoded for it), a sparse zoom taken
// by it, or a zoom picture from the read-out words that differs from the zoom picture of the decoded frame: its own
// trigger refinement (the zoom's column width), the window's sample range at either end of the record, the join at the
// window's left edge, clipping, Dots, one, two and four channels.
#[test]
fn the_zoom_from_the_codes_equals_the_zoom_of_the_decoded_frame() {
    let (zw, zh) = (970, 200);
    let (mut dense, mut sparse) = (0, 0);
    for (mask, n, tdiv) in [(1u32, 100_000u32, 1e-5), (3, 70_312, 1e-5), (15, 30_000, 1e-5), (1, 12_512, 1e-6)] {
        let dt = hz::ratio(mask) as f64 / 1.25e9;
        for dots in [false, true] {
            let m = view(tdiv, mask, dots);
            for (zdiv, zdelay) in windows(n as f64 / 2.0 * dt).into_iter().filter(|w| w.0 < tdiv) {
                let zm = zoom_of(&m, zdiv, zdelay);
                for (name, sig) in signals() {
                    let (bytes, fb, s, p) = frames_of(mask, n, 3, &sig);
                    let (mut a, mut b) = (Phosphor::new(zw, zh), Phosphor::new(zw, zh));
                    let what = format!("{name} mask {mask} n {n} dots {dots} zoom {zdiv} at {zdelay}");
                    let mut drew = None;
                    for chunk in bytes.chunks_exact(fb) {
                        let f = crate::board::dho::hw::decode(chunk, &s, &p, 0);
                        draw_frame(&mut a, &zm, &f, None);
                        let mut g = Frame::default();
                        let lay = crate::board::dho::hw::codes_into(chunk, &s, &p, 0, &mut g).expect("raw frame");
                        drew = Some(draw_frame_codes(&mut b, &zm, &g, chunk, &lay, None).is_some());
                    }
                    let x_per_sample = dt / zdiv * zw as f64 / HDIV as f64;
                    assert_eq!(drew, Some(x_per_sample <= 0.5), "{what}: {x_per_sample} columns a sample");
                    if x_per_sample > 0.5 {
                        sparse += 1;
                        continue;
                    }
                    dense += 1;
                    assert!(a.map.iter().any(|map| any_count(map)), "{what}: nothing in the zoom window");
                    for c in 0..NCH {
                        assert!(a.map[c] == b.map[c], "{what}: CH{} differs", c + 1);
                    }
                }
            }
        }
    }
    assert!(dense >= 40 && sparse >= 8, "dense {dense}, sparse {sparse}");
}

/// A batch's main and zoom pictures as the workers draw them: `batches` batches of `bytes` (`fb` a frame) under the
/// view `m` with the zoom `zm`, `workers` workers and the acquisition thread's helper. Returns both pictures, the frames
/// merged and the frames decoded.
fn workers_draw(
    (bytes, fb, s, p): (&[u8], usize, &Settings, &hz::Params),
    (m, zm): (&Model, &Model),
    ((w, h), (zw, zh)): Dims,
    workers: usize,
    batches: usize,
) -> (Pipe, Phosphor, Phosphor, u64, usize) {
    let pipe = Pipe::start(workers, false, fresh());
    pipe.set_view_zoom(Some(m), w, h, Some((zm, zw, zh)));
    let (cs, cp) = (s.clone(), *p);
    let codes: CodesInto =
        Arc::new(move |c: &[u8], f: &mut Frame| crate::board::dho::hw::codes_into(c, &cs, &cp, 0, f));
    let decoded: &'static AtomicUsize = Box::leak(Box::default());
    let (ds, dp) = (s.clone(), *p);
    let decode: DecodeInto = Arc::new(move |c: &[u8], f: &mut Frame| {
        decoded.fetch_add(1, Ordering::Relaxed);
        crate::board::dho::hw::decode_into(c, &ds, &dp, 0, f)
    });
    let n = bytes.len() / fb;
    let mut hp = Helper::default();
    for _ in 0..batches {
        let b = pipe.feed_codes(Box::new(Bytes(bytes.to_vec())), fb, 0, n, 0, decode.clone(), Some(codes.clone()));
        while pipe.help(&mut hp) {}
        drop(b);
        settle(&pipe);
        pipe.help_done(&mut hp);
    }
    let (mut got, mut gotz) = (Phosphor::new(w, h), Phosphor::new(zw, zh));
    let mut frames = 0;
    while pending(&pipe) {
        frames += pipe.merge(&mut got, Some(&mut gotz), &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0)).frames;
    }
    (pipe, got, gotz, frames, decoded.load(Ordering::Relaxed))
}

// Break it catches (step 9): the zoom gate left on the codes route (every frame of a zoomed view decoded), the zoom
// bands missing frames of a drawer, holding them twice or put together at the wrong columns, the zoom drawn into the
// main bands or the main picture into the zoom's, a second charge or a drawer's own set for the zoom, the bands taken
// for Dots, a charge not given back; and a sparse zoom, which still decodes, drawing other pictures.
#[test]
fn the_workers_draw_the_zoom_from_the_codes_in_the_batchs_bands() {
    let dims = ((970, 448), (970, 200));
    let batches = 2;
    let (_, sig) = signals()[0];
    for (mask, n) in [(1u32, 100_000u32), (15, 30_000)] {
        let half = n as f64 / 2.0 * hz::ratio(mask) as f64 / 1.25e9;
        let (bytes, fb, s, p) = frames_of(mask, n, 9, &sig);
        assert!(fb >= CODES_MIN_BYTES);
        for (workers, dots) in [(0, false), (1, false), (2, false), (4, false), (2, true)] {
            let m = view(1e-5, mask, dots);
            // a dense zoom (codes, no decode) and, for one channel, a sparse one (decoded, the pictures unchanged)
            let zooms = [(1e-6, 0.3123 * half, true), (1e-7, 0.0, false)];
            for (zdiv, zdelay, dense) in zooms.into_iter().filter(|z| z.2 || mask == 1) {
                let zm = zoom_of(&m, zdiv, zdelay);
                let (pipe, got, gotz, frames, decoded) =
                    workers_draw((&bytes, fb, &s, &p), (&m, &zm), dims, workers, batches);
                let at = format!("mask {mask} workers {workers} dots {dots} zoom {zdiv}");
                let k = batches as u16;
                assert_eq!(frames, 9 * k as u64, "{at}");
                assert_eq!(decoded, if dense { 0 } else { 9 * batches }, "{at}: frames decoded");
                let want = reference(&bytes, fb, &s, &p, &m, dims.0 .0, dims.0 .1).0;
                let wantz = reference(&bytes, fb, &s, &p, &zm, dims.1 .0, dims.1 .1).0;
                assert!(wantz.map.iter().any(|map| any_count(map)), "{at}: nothing in the zoom window");
                for c in 0..NCH {
                    let times = |map: &[u16]| map.iter().map(|&x| x.saturating_mul(k)).collect::<Vec<u16>>();
                    assert!(got.map[c] == times(&want.map[c]), "{at}: CH{} of the main picture differs", c + 1);
                    assert!(gotz.map[c] == times(&wantz.map[c]), "{at}: CH{} of the zoom picture differs", c + 1);
                }
                let mb = pipe.mail.lock().unwrap();
                if dense && !dots {
                    // one picture a batch, main and zoom, none a drawer
                    assert_eq!((mb.band_sets, mb.sets), (batches as u64, 0), "{at}");
                    assert!(mb.bands.iter().all(|b| b.dims() == dims), "{at}: bands kept without the zoom");
                } else {
                    assert_eq!(mb.band_sets, 0, "{at}: bands taken");
                }
                drop(mb);
                assert_eq!(pipe.pool.ledger().charged(Owner::Contribution), 0, "{at}: every charge back");
            }
        }
    }
}

// Break it catches: bands kept for a view without the zoom reused for one with it (no zoom bands: the zoom picture
// left empty), or the other way round (the zoom bands drawn and put together with the zoom off); spares of the sizes
// before the switch kept beside the current ones (held for nothing, `take_bands` reuses only the current sizes).
#[test]
fn bands_follow_the_zoom_on_and_off() {
    let dims = ((970, 448), (970, 200));
    let (_, sig) = signals()[0];
    let (bytes, fb, s, p) = frames_of(1, 100_000, 5, &sig);
    let m = view(1e-5, 1, false);
    let zm = zoom_of(&m, 1e-6, 1e-6);
    let pipe = Pipe::start(2, false, fresh());
    let (cs, cp) = (s.clone(), p);
    let codes: CodesInto =
        Arc::new(move |c: &[u8], f: &mut Frame| crate::board::dho::hw::codes_into(c, &cs, &cp, 0, f));
    let wantz = reference(&bytes, fb, &s, &p, &zm, dims.1 .0, dims.1 .1).0;
    for zoom in [false, true, false, true] {
        if zoom {
            pipe.set_view_zoom(Some(&m), dims.0 .0, dims.0 .1, Some((&zm, dims.1 .0, dims.1 .1)));
        } else {
            pipe.set_view(Some(&m), dims.0 .0, dims.0 .1);
        }
        pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 5, 0, dec(&s, &p), Some(codes.clone()));
        settle(&pipe);
        let (mut got, mut gotz) = (Phosphor::new(dims.0 .0, dims.0 .1), Phosphor::new(dims.1 .0, dims.1 .1));
        let mut frames = 0;
        while pending(&pipe) {
            frames += pipe.merge(&mut got, Some(&mut gotz), &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0)).frames;
        }
        assert_eq!(frames, 5, "zoom {zoom}");
        let now = if zoom { dims } else { (dims.0, (1, 1)) };
        let mb = pipe.mail.lock().unwrap();
        assert!(!mb.bands.is_empty(), "zoom {zoom}: no bands kept");
        assert!(mb.bands.iter().all(|b| b.dims() == now), "zoom {zoom}: spares of other sizes kept");
        drop(mb);
        if zoom {
            assert!(gotz.map[0] == wantz.map[0], "the zoom picture differs");
        } else {
            assert!(gotz.map.iter().all(|map| !any_count(map)), "zoom maps merged with the zoom off");
        }
    }
}

// Break it catches (step 9): the zoom's bands, columns or column width taken from the main picture (every other test's
// zoom is as wide as the main picture), a band boundary of the zoom outside its own width, and the zoom's sample range
// or join wrong at the record's ends or at a delay of no whole sample, whoever draws the frames.
#[test]
fn the_zoom_at_its_own_width_equals_the_decoded_zoom() {
    let main = (970, 448);
    let batches = 1;
    let (_, sig) = signals()[0];
    let mut cases = 0;
    for (mask, n) in [(1u32, 100_000u32), (3, 70_312), (15, 30_000)] {
        let dt = hz::ratio(mask) as f64 / 1.25e9;
        let half = n as f64 / 2.0 * dt;
        let (bytes, fb, s, p) = frames_of(mask, n, 4, &sig);
        let m = view(1e-5, mask, false);
        let want = reference(&bytes, fb, &s, &p, &m, main.0, main.1).0;
        for (zw, zh) in [(640, 300), (1001, 137), (243, 90)] {
            for (zdiv, zdelay) in [(1e-6, -0.95 * half), (2e-6, 0.9 * half), (5e-7, 0.3123 * half)] {
                let zm = zoom_of(&m, zdiv, zdelay);
                let dense = dt / zdiv * zw as f64 / HDIV as f64 <= 0.5;
                let wantz = reference(&bytes, fb, &s, &p, &zm, zw, zh).0;
                for workers in [0, 1, 3, 4] {
                    let at = format!("mask {mask} zoom {zw}x{zh} {zdiv} at {zdelay} workers {workers}");
                    let (pipe, got, gotz, frames, decoded) =
                        workers_draw((&bytes, fb, &s, &p), (&m, &zm), (main, (zw, zh)), workers, batches);
                    assert_eq!(frames, 4, "{at}");
                    assert_eq!(decoded == 0, dense, "{at}: {decoded} frames decoded");
                    assert!(wantz.map.iter().any(|map| any_count(map)), "{at}: nothing in the zoom window");
                    for c in 0..NCH {
                        assert!(got.map[c] == want.map[c], "{at}: CH{} of the main picture differs", c + 1);
                        assert!(gotz.map[c] == wantz.map[c], "{at}: CH{} of the zoom picture differs", c + 1);
                    }
                    assert_eq!(pipe.pool.ledger().charged(Owner::Contribution), 0, "{at}: every charge back");
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 3 * 3 * 3 * 4);
}
