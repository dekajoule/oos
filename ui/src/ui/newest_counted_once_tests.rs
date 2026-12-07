// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The statistics of the measurements over a batch whose newest record the deposit workers draw (draw-pipeline plan,
//! step 2a): each frame counted once. The other tests of the acquisition are in `acquisition_tests.rs`.

use super::*;
use crate::board::pipe::{Counters, DecodeInto, Feed, RawBatch, Workers};
use crate::board::Frame;
use oos_hal::dho::hz;
use oos_hal::dho::seq::Settings;
use std::sync::Arc;

/// A read-out buffer.
struct Bytes(Vec<u8>);

impl RawBatch for Bytes {
    fn bytes(&self) -> &[u8] {
        &self.0
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
        self
    }
}

/// Ten frames of CH1 alone, 12 512 points each at 1.25 GSa/s: a sine with its rising zero crossing near the trigger
/// point, every fifth frame shifted up (another peak-peak).
fn ten_frames() -> (Vec<u8>, usize, Settings, hz::Params) {
    let memsel = 12_512u32;
    let p = hz::Params {
        ratio: 1,
        rate: 1_250_000_000,
        memsel,
        dot_fs: 800_000,
        seg: 0,
        max_frames: 1000,
        pre: memsel / 2,
        post: memsel / 2,
    };
    let s = Settings { mask: 1, window: None, compress: 1, header: false, ..Settings::default() };
    let fb = oos_hal::dho::seq::frame_bytes(&s, &p);
    let mut bytes = Vec::new();
    for k in 0..10 {
        for i in 0..memsel as usize {
            let ph = (i as f64 - memsel as f64 / 2.0) / 400.0 * std::f64::consts::TAU;
            let v = 0.9 * ph.sin() + if k % 5 == 0 { 0.05 } else { 0.0 };
            bytes.extend(((32768.0 + v * 7500.0) as u16).to_le_bytes());
        }
    }
    assert_eq!(bytes.len(), 10 * fb, "frame layout");
    (bytes, fb, s, p)
}

// Break it catches (ADR 0098: the screen's copy of a record the workers draw is the tap for the other readers, no
// second contribution): the newest record of a batch counted twice in the statistics, once in the workers' per-frame
// statistics and once more, or once a measurement pass, from its copy on the record path.
#[test]
fn the_newest_record_a_batch_drew_is_counted_once() {
    use crate::wave::Source;
    let c: &'static Counters = Box::leak(Box::default());
    let pipe: &'static crate::drawpipe::Pipe = Box::leak(Box::new(crate::drawpipe::Pipe::start(1, false, c)));
    let _own = crate::drawpipe::own(pipe);
    let (bytes, fb, s, p) = ten_frames();
    let decode: DecodeInto = {
        let (s, p) = (s.clone(), p);
        Arc::new(move |b: &[u8], f: &mut Frame| crate::board::dho::hw::decode_into(b, &s, &p, 0, f))
    };
    let frame = |k: usize, seq| {
        let mut f = Frame::default();
        decode(&bytes[k * fb..(k + 1) * fb], &mut f);
        Frame { seq, ..f }
    };
    let shared: crate::board::HwShared = Default::default();
    let queue = |f: Frame| shared.lock().unwrap().queue.push_back(f);
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    // CH1 alone, Lines, 1 us/div: the workers draw a batch's newest record from its codes (`admits_newest`)
    ui.m.tscale = tscales().iter().position(|&t| (t as f64 - 1e-6).abs() < 1e-9).unwrap();
    ui.m.ch.iter_mut().enumerate().for_each(|(k, ch)| (ch.on, ch.offset) = (k == 0, 0.0));
    (ui.m.dots, ui.m.trig_level, ui.m.run) = (false.into(), 0.0, RunState::Run);
    let (mut sc, cv) = (crate::scpi::Scpi::open(0), crate::gfx::Canvas::new(W, H));
    assert_eq!(testkit::q(&mut sc, &mut ui, &cv, ":MEASure:ITEM VPP,CHANnel1"), "");
    let mut ask = |ui: &mut Ui, query: &str| -> f64 { testkit::q(&mut sc, ui, &cv, query).trim().parse().unwrap() };
    const CNT: &str = ":MEASure:STATistic:ITEM? CNT,VPP,CHANnel1";
    // a record of the screen's own
    ui.step(1.0 / 30.0);
    queue(Frame { stamp: ui.m.hw_stamp, ..frame(0, 1) });
    ui.step(1.0 / 30.0);
    assert_eq!((ask(&mut ui, CNT) as u64, ui.counts.used), (1, 1), "the screen's own record");
    // a batch of ten, its newest admitted: the screen's copy first, the workers' merge a step later
    let stamp = ui.m.hw_stamp;
    let gen = pipe.admits_newest(&Frame { stamp, ..frame(9, 11) }).expect("the view admits the newest");
    queue(Frame { stamp, drawn: true, ..frame(9, 11) });
    ui.step(1.0 / 30.0);
    assert_eq!(ask(&mut ui, CNT) as u64, 1, "the copy of a record the workers draw adds no value to the statistics");
    // its value is still the one shown
    for query in [":MEASure:ITEM? VPP,CHANnel1", ":MEASure:STATistic:ITEM? CURRent,VPP,CHANnel1"] {
        let v = ask(&mut ui, query);
        assert!(v.is_finite() && v > 0.0, "{}: {}", query, v);
    }
    let feed = Feed {
        raw: Box::new(Bytes(bytes.clone())),
        fb,
        first: 0,
        frames: 10,
        stamp,
        seq0: 2,
        newest: Some((9, gen)),
        decode: decode.clone(),
        codes: None,
        pool: 64,
        reservation: Default::default(),
    };
    // the acquisition thread's intake of the ten, handed on with the batch
    Counters::add(&c.intake, 10);
    Workers::feed(pipe, feed);
    while pipe.busy() {
        std::thread::yield_now();
    }
    ui.step(1.0 / 30.0);
    // eleven frames used, each counted once: the own record, and the batch in the workers' statistics
    assert_eq!((ask(&mut ui, CNT) as u64, ui.counts.used), (11, 11), "statistics count against frames used");
    assert_eq!(c.measured.load(std::sync::atomic::Ordering::Relaxed), 10, "the workers measured the batch");
}
