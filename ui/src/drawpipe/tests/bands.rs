// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! A batch's picture in bands (draw-pipeline plan, step 6): one picture whoever draws the batch, the frames of
//! every drawer in it, exactly the picture `draw_frame` draws on each frame.

use super::*;

/// A batch on the codes route: `frames` frames of channels `mask`, `n` points each, a sine with a per-frame shift; each
/// channel swings further than the one before, so its rows are its own (a band keeping another channel's rows shows).
fn codes_batch(mask: u32, n: u32, frames: usize) -> (Vec<u8>, usize, Settings, hz::Params, CodesInto) {
    let sig = |k: usize, c: usize, i: usize| {
        (0.3 + 0.2 * c as f64)
            * (((i as f64 + (k % 7) as f64 * 0.13 - n as f64 / 2.0) / 400.0)
                * (1.0 + c as f64 * 0.5)
                * std::f64::consts::TAU)
                .sin()
            + if k.is_multiple_of(5) { 0.05 } else { 0.0 }
    };
    let (bytes, fb, s, p) = frames_of(mask, n, frames, &sig);
    let (cs, cp) = (s.clone(), p);
    let codes: CodesInto =
        Arc::new(move |c: &[u8], f: &mut Frame| crate::board::dho::hw::codes_into(c, &cs, &cp, 0, f));
    (bytes, fb, s, p, codes)
}

// Break it catches: a band of the picture missing frames of a drawer or holding them twice, bands composed at the
// wrong columns, statistics counted per band instead of per frame, the drawers' own full pictures still taken on the
// codes route (memory growing with the drawers), Dots left out of the bands or drawn into them at band-local columns
// (step 7), a band keeping the rows of another channel, for one, two and four channels and none to four workers.
#[test]
fn a_batch_in_bands_is_one_picture_whoever_draws_it() {
    let (w, h) = (970, 448);
    for (mask, n) in [(1u32, 100_000u32), (3, 70_312), (15, 30_000)] {
        for (workers, dots) in [0, 1, 2, 4].into_iter().flat_map(|k| [(k, false), (k, true)]) {
            let mut m = model(1e-5, false, dots);
            for c in 0..NCH {
                m.ch[c].on = mask & (1 << c) != 0;
            }
            m.meas = Vec::new();
            let (bytes, fb, s, p, codes) = codes_batch(mask, n, 9);
            assert!(fb >= CODES_MIN_BYTES);
            let pipe = Pipe::start(workers, false, fresh());
            pipe.set_view(Some(&m), w, h);
            let batches = 3;
            let mut hp = Helper::default();
            for _ in 0..batches {
                let b = pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 9, 0, dec(&s, &p), Some(codes.clone()));
                while pipe.help(&mut hp) {}
                drop(b);
                settle(&pipe);
                pipe.help_done(&mut hp);
            }
            let mut got = Phosphor::new(w, h);
            let (mut edges, mut off) = ([0u64; 4], (0.0, 0.0));
            let n_got = pipe.merge(&mut got, None, &mut Renew::Keep, &mut edges, &mut off);
            let (want, trig, wedges, woff, _) = reference(&bytes, fb, &s, &p, &m, w, h);
            let at = format!("mask {} workers {} dots {}", mask, workers, dots);
            let k = batches as u64;
            assert_eq!((n_got.frames, n_got.triggered, edges), (9 * k, trig * k, wedges.map(|e| e * k)), "{}", at);
            assert!((off.0 - woff.0 * k as f64).abs() <= 1e-9 * woff.0.abs().max(1.0) * k as f64, "{}", at);
            assert!(off.1 == woff.1, "{}", at);
            for c in 0..NCH {
                let scaled: Vec<u16> = want.map[c].iter().map(|&x| x.saturating_mul(batches as u16)).collect();
                assert!(got.map[c] == scaled, "{}: CH{} differs", at, c + 1);
            }
            let mb = pipe.mail.lock().unwrap();
            // one picture a batch, none a drawer, lines and Dots alike
            assert_eq!((mb.band_sets, mb.sets), (k, 0), "{}", at);
            assert!(mb.bands.len() <= Mail::BAND_SPARES, "{}", at);
            assert_eq!(pipe.pool.ledger().charged(Owner::Contribution), 0, "{}: every charge back", at);
        }
    }
}

// Break it catches: bands that leave columns out, overlap, or grow past the plan's 243 columns.
#[test]
fn the_bands_cover_the_picture() {
    let cols = |w| crate::drawpipe::bands::columns(w).collect::<Vec<_>>();
    assert_eq!(cols(970), [0..243, 243..486, 486..729, 729..970]);
    assert_eq!((cols(100).len(), cols(100).first().cloned()), (1, Some(0..100)));
    assert_eq!(cols(486), [0..243, 243..486]);
    assert!(cols(0).is_empty());
}
