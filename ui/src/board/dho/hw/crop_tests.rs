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

/// The settings, record and batch plan of `m` with the play window `on` or off (the switch decides the factor too: a
/// played crop gains, `live_compress`).
fn plan(m: &Model, on: bool) -> (Settings, hz::Params, Settings) {
    compress::force_play_window(Some(on));
    let s = settings(m, false);
    // the record as `configure` places it: a delay moves its trigger point
    let p = seq::State::handover(s.mask, None).configure(&s, None, None).unwrap().1;
    let b = batch_plan(&s, &p);
    compress::force_play_window(None);
    (s, p, b)
}

// Break it catches: the short slow record of Auto depth Extended read raw although its batch plays a crop of 67 % of
// the record (1 ch 100 us/div with a crop of 78 %: 351-352 records/s at k 15 against 321-323 raw on the DHO924S; 2 to 4
// channels there compress already), compressed with the switch off (then the whole record is played, which lost 2.3 %
// at 100 us/div), a longer record compressed for its crop (1 and 2 ch 200 us/div, 3.2 ms: +-0 on the unit; 1 ch 1
// ms/div, 16 ms: no gain, fresh pictures 96.6 % -> 87-88 %; 500 us/div, 8 ms), or a factor other than that of `k_for`.
#[test]
fn a_played_crop_compresses_the_short_slow_records() {
    // 1 ch 100 us/div
    let m = view(100e-6, 1);
    let (off, _, _) = plan(&m, false);
    assert_eq!(off.compress, 1, "the switch off");
    let (s, p, b) = plan(&m, true);
    assert_eq!((p.memsel, s.compress), (100_000, 15));
    assert_eq!(Settings { compress: 1, ..s.clone() }, off, "only the factor");
    let (n, _) = b.window.expect("compressed without its crop");
    assert!(n <= p.memsel - p.memsel / compress::CROP_LEFT_OUT_DIV, "{n} of {} points", p.memsel);
    assert_eq!(seq::crop_ok(&b, &p), Ok(()));
    // a longer record stays raw with the switch on too, although its batch would play a crop of 67 % at k 12 or 15
    let long = [
        ("1ch-200us", 200e-6, 1),
        ("2ch-200us", 200e-6, 2),
        ("1ch-500us", 500e-6, 1),
        ("1ch-1ms", 1e-3, 1),
        ("4ch-1ms", 1e-3, 4),
    ];
    for (name, tdiv, channels) in long {
        let m = view(tdiv, channels);
        let (s, p, _) = plan(&m, true);
        assert_eq!((p.memsel, s.compress), (100_000, 1), "{name}");
        compress::force_play_window(Some(true));
        let b = batch_plan(&Settings { compress: 15, ..s.clone() }, &p);
        compress::force_play_window(None);
        assert!(b.window.is_some_and(|w| w.0 <= 67_080), "{name}: {:?}", b.window);
    }
}

// Break it catches: a factor decided on the centred record while `configure` moves the record with the delay (the
// trigger point `pre` with it), so the crop `live_compress` counts is not the one `batch_plan` plays: Auto depth Screen
// at 3, -3 or 5 div read k 15 although its batch plays a crop of 95 % (under the eighth; the whole record compressed
// lost), or Auto depth Extended at 8 div read raw although its crop (the screen held at the record's end, its margins
// the trigger's near window, `policy::compress::crop_margin`) leaves out 16 %.
#[test]
fn a_delayed_record_compresses_only_for_the_crop_its_batch_plays() {
    // (depth, delay in div, factor, the points the batch plays at k 15)
    let cases = [
        (AutoDepth::Screen, 0.0, 1, Some(66_960)),
        (AutoDepth::Screen, 3.0, 1, Some(66_960)),
        (AutoDepth::Screen, -3.0, 1, Some(66_960)),
        (AutoDepth::Screen, 5.0, 1, Some(66_960)),
        (AutoDepth::Extended, 3.0, 15, Some(67_080)),
        (AutoDepth::Extended, 6.0, 15, Some(73_320)),
        (AutoDepth::Extended, 8.0, 15, Some(83_520)),
    ];
    for (depth, delay, k, crop) in cases {
        let mut m = view(100e-6, 1);
        m.auto_depth = depth;
        m.delay = (delay * 100e-6) as f32;
        let (s, p, b) = plan(&m, true);
        assert_eq!(s.compress, k, "{depth:?}, delay {delay} div");
        compress::force_play_window(Some(true));
        let at_15 = batch_plan(&Settings { compress: 15, ..s.clone() }, &p);
        compress::force_play_window(None);
        assert_eq!(at_15.window.map(|w| w.0), crop, "{depth:?}, delay {delay} div: the crop at k 15");
        // what the factor counted is what the batch plays
        if k > 1 {
            assert_eq!(b.window, at_15.window, "{depth:?}, delay {delay} div");
        }
    }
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
        let (_, p, off) = plan(&m, false);
        let (_, _, on) = plan(&m, true);
        // without a forced switch the plan is that of the switch as the process reads it: on by default
        let unforced = batch_plan(&settings(&m, false), &p);
        assert_eq!(unforced, if compress::play_window_on() { on.clone() } else { off.clone() }, "{name}: the switch");
        assert_eq!(off.window, None, "{name}: the switch off plays the whole record");
        match on.window {
            Some((n, at)) => {
                assert!(on.compress > 1, "{name}: a crop without compression");
                // the factor differs only where the crop alone gains (the slow views: raw with the switch off)
                assert!(off.compress == on.compress || off.compress == 1, "{name}: k {} off", off.compress);
                let same = Settings { window: Some((n, at)), frames: on.frames, compress: on.compress, ..off.clone() };
                assert_eq!(on, same, "{name}");
                assert_eq!(seq::crop_ok(&on, &p), Ok(()), "{name}");
                assert!(n < p.memsel && on.frames >= off.frames, "{name}: {n} of {} points", p.memsel);
                assert!(seq::frame_bytes(&on, &p) < seq::frame_bytes(&off, &p), "{name}");
            }
            None => assert_eq!(on, off, "{name}: no crop, the same plan"),
        }
        // the samples a record plays set the records a second: the screen and the trigger's near window
        // (`policy::compress::crop_margin`), 67 k of 100 k at 1 ch 10 us/div (78 k with margins of an eighth of a
        // screen) and 33 k of 35 k at 4 ch 10 us/div (none cropped with them)
        let played = |n: u32| Some((n, on.compress));
        match name {
            "1ch-10us" => assert_eq!(on.window.map(|w| (w.0, 15)), played(67_080), "{name}"),
            "4ch-10us" => assert_eq!(on.window.map(|w| (w.0, 7)), played(33_376), "{name}"),
            _ => {}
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
        [("1ch-10us", 10e-6, 1), ("4ch-10us", 10e-6, 4), ("1ch-100us", 100e-6, 1), ("2ch-100us", 100e-6, 2)]
    {
        let m = view(tdiv, channels);
        let (_, p, on) = plan(&m, true);
        let Some((n, at)) = on.window else { continue };
        // the whole record at the same factor
        let off = Settings { window: None, ..on.clone() };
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
        assert!(!crate::compress::cropped(&decode(&whole, &off, &p, 1)), "{name}: the whole record");
        assert!(crate::compress::cropped(&decode(&crop, &on, &p, 1)), "{name}: the crop");
        assert_eq!(a.1 - lo / k, b.1, "{name}: the trigger point of the cropped frame");
        assert_eq!(a.0, b.0, "{name}: triggered");
        for c in 0..channels {
            let differ = a.2[c].iter().zip(&b.2[c]).filter(|(x, y)| x != y).count();
            assert_eq!(differ, 0, "{name}: CH{} differs in {differ} cells", c + 1);
        }
        cropped += 1;
    }
    assert_eq!(cropped, 4, "1ch-10us, 4ch-10us, 1ch-100us and 2ch-100us are cropped");
}

// Break it catches: a cropped frame whose software trigger takes an edge beyond its near window (the wide search of a
// whole record below the full rate, up to half a screen): its screen then runs past the crop, whose margins hold only
// that window (`policy::compress::crop_margin`), and the columns beyond it stay dark (1 ch 10 us/div); a whole record
// kept to the near window; or another trigger type than the edge kept to it on a crop.
#[test]
fn a_cropped_frame_takes_its_edge_in_the_near_window() {
    use crate::drawpipe::draw_frame;
    use crate::wave::Phosphor;
    for (name, tdiv, channels) in [("1ch-10us", 10e-6, 1), ("4ch-10us", 10e-6, 4)] {
        let m = view(tdiv, channels);
        let (_, p, on) = plan(&m, true);
        let (_, at) = on.window.unwrap();
        let off = Settings { window: None, ..on.clone() };
        let k = seq::compress_k(&on, &p) as usize;
        let lo = (p.pre as i64 + at) as usize;
        let screen = crate::board::policy::deep::screen(tdiv, p.rate as f64) as f64;
        let margin = k * crate::board::policy::compress::crop_margin(screen / k as f64) as usize;
        // the rising crossing a quarter of a period, one and a half margins, after the trigger point (beyond the near
        // window, within the moved screen's reach of the whole record): at `pre` the sine is at its low
        let edge = p.pre as usize + 3 * margin / 2;
        let recs: Vec<Vec<u16>> =
            (0..channels).map(|c| sine(p.memsel as usize, edge, 6.0 * margin as f64, c)).collect();
        let whole = decode(&pairs_bytes(&recs, 0, seq::compressed_len(&off, &p) as usize, k), &off, &p, 1);
        let crop = decode(&pairs_bytes(&recs, lo, seq::compressed_len(&on, &p) as usize, k), &on, &p, 1);
        // the premise: the edge lies within half a screen, beyond the near window; a whole record searches half a
        // screen unless it was read at the full rate (4 ch 10 us/div: 312.5 MSa/s, the near window already)
        let full = whole.full_rate;
        assert_eq!((crate::wave::trig_near_only(&m, &whole), full), (full, name == "4ch-10us"), "{name}");
        assert!(crate::wave::trig_near_only(&m, &crop), "{name}: the crop its near window");
        // only for an edge trigger (the compression runs under no other): a pulse trigger fires at the end of its
        // condition and keeps its search, as on a whole record read below the full rate
        let pulse = Model { trig_type: TrigType::Pulse, ..m.clone() };
        assert!(!crate::wave::trig_near_only(&pulse, &crop), "{name}: a pulse trigger on the crop");
        let lit = |f: &crate::board::Frame| {
            let mut ph = Phosphor::new(1000, 480);
            draw_frame(&mut ph, &m, f, None);
            (0..ph.w).filter(|&x| (0..ph.h).any(|y| ph.map[0][y * ph.w + x] != 0)).count()
        };
        assert_eq!(lit(&whole), 1000, "{name}: the whole record covers the moved screen");
        assert_eq!(lit(&crop), 1000, "{name}: the crop's screen stays inside it");
    }
}

// Break it catches: margins narrower than the near window reaches (`policy::compress::crop_margin`): a cropped frame
// whose edge lies at the end of its near window moves its screen that far, past a crop with less, and its picture is
// no longer that of the whole record (columns dark at the screen's edge).
#[test]
fn a_cropped_frame_with_its_edge_at_the_end_of_the_near_window_draws_the_whole_records_screen() {
    use crate::drawpipe::draw_frame;
    use crate::wave::Phosphor;
    for (name, tdiv, channels) in [("1ch-10us", 10e-6, 1), ("4ch-10us", 10e-6, 4)] {
        let m = view(tdiv, channels);
        let (_, p, on) = plan(&m, true);
        let (_, at) = on.window.unwrap();
        let off = Settings { window: None, ..on.clone() };
        let k = seq::compress_k(&on, &p) as usize;
        let lo = (p.pre as i64 + at) as usize;
        let screen = crate::board::policy::deep::screen(tdiv, p.rate as f64) as f64 / k as f64;
        // the last points of the near window (a column of smoothing short of its end), in samples
        let reach = k * (oos_dsp::edges::near::near_span(oos_dsp::edges::near::near_col(screen)) - 8);
        let edge = p.pre as usize + reach;
        let recs: Vec<Vec<u16>> = (0..channels).map(|c| sine(p.memsel as usize, edge, 4.0 * reach as f64, c)).collect();
        let whole = decode(&pairs_bytes(&recs, 0, seq::compressed_len(&off, &p) as usize, k), &off, &p, 1);
        let crop = decode(&pairs_bytes(&recs, lo, seq::compressed_len(&on, &p) as usize, k), &on, &p, 1);
        let draw = |f: &crate::board::Frame| {
            let mut ph = Phosphor::new(1000, 480);
            draw_frame(&mut ph, &m, f, None);
            let lit = (0..ph.w).filter(|&x| (0..ph.h).any(|y| ph.map[0][y * ph.w + x] != 0)).count();
            (lit, ph.map[0].clone())
        };
        let (a, b) = (draw(&whole), draw(&crop));
        assert_eq!((a.0, b.0), (1000, 1000), "{name}: columns lit");
        assert!(a.1 == b.1, "{name}: the crop draws the whole record's picture");
        // the premise: the software trigger took that edge, at the end of the near window
        let x_per_point = crop.dt / tdiv * 1000.0 / HDIV as f64;
        let src = &crop.ch[m.trig_src];
        let t = crate::drawpipe::refine_edge(&m, &crop, crate::compress::smooth_len(x_per_point), |e| {
            oos_dsp::edges::near::edge_smooth_near(src, crop.pre, e, |_| true)
        });
        let moved = (t.ti - crop.pre as f64) * k as f64;
        assert!((moved - reach as f64).abs() < 4.0 * k as f64, "{name}: moved {moved} samples, the edge at {reach}");
    }
}

/// `record` with its rising zero crossing at `edge` and a period of `period` samples (CH1; the others a little longer).
fn sine(memsel: usize, edge: usize, period: f64, c: usize) -> Vec<u16> {
    let period = period * (1.0 + 0.1 * c as f64);
    (0..memsel)
        .map(|i| {
            let phase = 2.0 * std::f64::consts::PI * (i as f64 - edge as f64) / period;
            let noise = ((i * 7919 + c * 31) % 97) as f64 - 48.0;
            (32_768.0 + 6_000.0 * phase.sin() + 4.0 * noise) as u16
        })
        .collect()
}
