// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The played window of the live compression (`acq.play_window`, `settings::play_window`, docs/fork/compress.md): the
//! batch plan with the switch on and off, and the picture of a cropped frame against the whole one.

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

/// The settings of `m` with the switch on (its factor: a cropped play also compresses where the raw read keeps pace,
/// `live_compress`), its record, and the batch plan with the play window `on` or off.
fn plan(m: &Model, on: bool) -> (Settings, hz::Params, Settings) {
    let s = with_switch(true, || settings(m, false));
    let p = hz::prep(s.mask, seq::tdiv_fs(s.tdiv), s.depth, 0);
    let b = with_switch(on, || batch_plan(&s, &p));
    (s, p, b)
}

/// `f` with the play window switch `on` for this thread.
fn with_switch<T>(on: bool, f: impl FnOnce() -> T) -> T {
    compress::force_play_window(Some(on));
    let r = f();
    compress::force_play_window(None);
    r
}

// Break it catches: the slow views read raw with the switch off (there the whole record's play lost: 1 ch 100 and
// 200 us/div -2.3 and -11.5 % records used on the DHO924S), or left raw with it on although the batch plays only its
// crop (the fork's v0.2.2 compresses them cropped at k 15: 455 against 416 records/s at 100 us/div, 58 against 47 at
// 1 ms/div). A view whose crop the switch does not play stays raw.
#[test]
fn a_cropped_play_compresses_the_slow_views() {
    for (name, tdiv, channels) in [("1ch-100us", 100e-6, 1), ("1ch-200us", 200e-6, 1), ("1ch-1ms", 1e-3, 1)] {
        let m = view(tdiv, channels);
        let off = with_switch(false, || settings(&m, false));
        assert_eq!(off.compress, 1, "{name}: the switch off");
        let (s, p, b) = plan(&m, true);
        assert_eq!((p.memsel, s.compress), (100_000, 15), "{name}");
        assert_eq!(Settings { compress: 1, ..s.clone() }, off, "{name}: only the factor");
        let (n, _) = b.window.unwrap_or_else(|| panic!("{name}: compressed without its crop"));
        assert!(n < p.memsel && seq::crop_ok(&b, &p).is_ok(), "{name}: {n} of {} points", p.memsel);
    }
    // the screen fills the record (Auto depth Screen): no crop saves anything, so every sample
    let mut m = view(100e-6, 1);
    m.auto_depth = AutoDepth::Screen;
    let s = with_switch(true, || settings(&m, false));
    let p = hz::prep(s.mask, seq::tdiv_fs(s.tdiv), s.depth, 0);
    assert!(with_switch(true, || batch_plan(&Settings { compress: 15, ..s.clone() }, &p)).window.is_none());
    assert_eq!(s.compress, 1, "a screen record");
}

// Break it catches: a crop with the switch off (the plan must stay as it was), a crop where nothing is compressed, a
// crop the HAL refuses (it would be read whole while the plan counts the crop's bytes), or one that does not leave
// out a part of the record and so buys no frames.
#[test]
fn the_switch_crops_only_compressed_batches() {
    for (name, tdiv, channels) in
        [("1ch-10us", 10e-6, 1), ("4ch-10us", 10e-6, 4), ("1ch-100us", 100e-6, 1), ("1ch-1ms", 1e-3, 1)]
    {
        let m = view(tdiv, channels);
        let (s, p, off) = plan(&m, false);
        let (_, _, on) = plan(&m, true);
        assert_eq!(off, batch_plan(&s, &p), "{name}: the switch off changes nothing");
        assert_eq!(off.window, None, "{name}");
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
