// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The played window of the live compression (`acq.play_window`, on by default, `settings::play_window`,
//! docs/fork/compress.md): the batch plan with the switch on and off, and the picture of a cropped frame against the
//! whole one.

use super::decode::decode;
use super::plan::batch_plan;
use super::settings::settings;
use crate::board::policy::compress;
use crate::model::*;
use oos_hal::dho::seq::{self, Settings};
use oos_hal::dho::{hz, pairs};

/// The model of a view: `channels` from CH1, `tdiv` per division, Auto depth, Dots Auto.
fn view(tdiv: f64, channels: usize) -> Model {
    let mut m = Model {
        dots: Dots::Auto,
        tscale: tscales().iter().position(|&t| (t as f64 - tdiv).abs() < tdiv * 1e-6).unwrap(),
        ..Default::default()
    };
    for c in 0..channels {
        m.ch[c].on = true;
    }
    m
}

/// The settings, record and batch plan of `m` with the play window `on` or off.
fn plan(m: &Model, on: bool) -> (Settings, hz::Params, Settings) {
    let s = settings(m, false);
    let p = hz::prep(s.mask, seq::tdiv_fs(s.tdiv), s.depth, 0);
    compress::force_play_window(Some(on));
    let b = batch_plan(&s, &p);
    compress::force_play_window(None);
    (s, p, b)
}

// Break it catches: a crop with the switch off (the plan must stay as it was, the way back), a switch that does not
// decide the plan (`acq.play_window = off` or its default), a crop where nothing is compressed, a crop the HAL refuses
// (it would be read whole while the plan counts the crop's bytes), or one that does not leave out a part of the record
// and so buys no frames.
#[test]
fn the_switch_crops_only_compressed_batches() {
    for (name, tdiv, channels) in
        [("1ch-10us", 10e-6, 1), ("4ch-10us", 10e-6, 4), ("1ch-100us", 100e-6, 1), ("1ch-1ms", 1e-3, 1)]
    {
        let m = view(tdiv, channels);
        let (s, p, off) = plan(&m, false);
        let (_, _, on) = plan(&m, true);
        // without a forced switch the plan is that of the switch as the process reads it: on by default
        let unforced = batch_plan(&s, &p);
        assert_eq!(unforced, if compress::play_window_on() { on.clone() } else { off.clone() }, "{name}: the switch");
        assert_eq!(off.window, None, "{name}: the switch off plays the whole record");
        match on.window {
            Some((n, at)) => {
                assert!(on.compress > 1, "{name}: a crop without compression");
                assert_eq!(on, Settings { window: Some((n, at)), frames: on.frames, ..off.clone() }, "{name}");
                assert_eq!(seq::crop_ok(&on, &p), Ok(()), "{name}");
                assert!(n < p.memsel && on.frames >= off.frames, "{name}: {n} of {} points", p.memsel);
                assert!(seq::frame_bytes(&on, &p) < seq::frame_bytes(&off, &p), "{name}");
            }
            None => assert_eq!(on, off, "{name}: no crop, the same plan"),
        }
        if name == "1ch-10us" {
            assert!(on.window.is_some() && on.compress == 15, "{name}: k {}, {:?}", on.compress, on.window);
        }
        if on.compress <= 1 {
            assert_eq!(on.window, None, "{name}");
        }
    }
}

/// A record of `memsel` code words of `channels` channels: a sine with its rising zero crossing at the trigger point
/// `pre`, and a little fixed noise that moves the extremes inside every block of pairs.
fn record(memsel: usize, pre: usize, c: usize) -> Vec<u16> {
    let period = 6_000.0 + 1_000.0 * c as f64;
    (0..memsel)
        .map(|i| {
            let phase = 2.0 * std::f64::consts::PI * (i as f64 - pre as f64) / period;
            let noise = ((i * 7919 + c * 31) % 97) as f64 - 48.0;
            (32_768.0 + 6_000.0 * phase.sin() + 4.0 * noise) as u16
        })
        .collect()
}

/// The read-out bytes of the pairs of `channels` records from point `lo`, `len` points each, interleaved.
fn pairs_bytes(recs: &[Vec<u16>], lo: usize, len: usize, k: usize) -> Vec<u8> {
    let ch: Vec<Vec<u16>> = recs.iter().map(|r| pairs::model(&r[lo..lo + len * k], k, pairs::LAYOUT)).collect();
    (0..len).flat_map(|i| ch.iter().flat_map(move |c| c[i].to_le_bytes())).collect()
}

// Break it catches: a cropped frame whose trigger point is not the whole one's less the crop (`(pre - lo) / k`), a
// crop that leaves out samples the screen or the trigger search reads, or pairs from another grid: the screen columns
// of a cropped frame would differ from those of the whole record.
#[test]
fn a_cropped_frame_draws_the_screen_of_the_whole_one() {
    use crate::drawpipe::draw_frame;
    use crate::wave::Phosphor;
    let mut cropped = 0;
    for (name, tdiv, channels) in
        [("1ch-10us", 10e-6, 1), ("4ch-10us", 10e-6, 4), ("1ch-100us", 100e-6, 1), ("1ch-1ms", 1e-3, 1)]
    {
        let m = view(tdiv, channels);
        let (_, p, off) = plan(&m, false);
        let (_, _, on) = plan(&m, true);
        let Some((n, at)) = on.window else { continue };
        let k = seq::compress_k(&on, &p) as usize;
        let lo = (p.pre as i64 + at) as usize;
        assert_eq!(lo % (8 * k), 0, "{name}");
        let recs: Vec<Vec<u16>> = (0..channels).map(|c| record(p.memsel as usize, p.pre as usize, c)).collect();
        let whole = pairs_bytes(&recs, 0, seq::compressed_len(&off, &p) as usize, k);
        let crop = pairs_bytes(&recs, lo, seq::compressed_len(&on, &p) as usize, k);
        assert_eq!(crop.len(), seq::frame_bytes(&on, &p), "{name}");
        assert!(seq::compressed_len(&on, &p) as usize * k <= n as usize, "{name}");
        let draw = |bytes: &[u8], s: &Settings| {
            let f = decode(bytes, s, &p, 1);
            let mut ph = Phosphor::new(1000, 480);
            let triggered = draw_frame(&mut ph, &m, &f, None);
            assert!(ph.map[0].iter().any(|&v| v != 0), "{name}: an empty picture");
            (triggered, f.pre, std::mem::take(&mut ph.map))
        };
        let (a, b) = (draw(&whole, &off), draw(&crop, &on));
        assert_eq!(a.1 - lo / k, b.1, "{name}: the trigger point of the cropped frame");
        assert_eq!(a.0, b.0, "{name}: triggered");
        for c in 0..channels {
            let differ = a.2[c].iter().zip(&b.2[c]).filter(|(x, y)| x != y).count();
            assert_eq!(differ, 0, "{name}: CH{} differs in {differ} cells", c + 1);
        }
        cropped += 1;
    }
    assert!(cropped >= 1, "no view was cropped");
}
