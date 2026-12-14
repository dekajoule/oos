// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The statistics of the measurements over a batch whose newest record the deposit workers draw (draw-pipeline plan,
//! step 2a): each frame counted once. The other tests of the acquisition are in `acquisition_tests.rs`.

// the DHO800/DHO900's own frames and board; the MHO900 build runs its board's tests (`board::mho`)
#![cfg(oos_board = "dho")]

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

/// The screen, a pipe of its own with one deposit worker and the board's side: the screen's own records, and batches
/// of ten whose newest the view admits (`Pipe::admits_newest`), its copy queued for the screen.
struct Bench {
    c: &'static Counters,
    pipe: &'static crate::drawpipe::Pipe,
    _own: crate::drawpipe::Own,
    bytes: Vec<u8>,
    fb: usize,
    decode: DecodeInto,
    shared: crate::board::HwShared,
    ui: Ui,
    sc: crate::scpi::Scpi,
    cv: crate::gfx::Canvas,
    /// the number of the last frame (`Frame::seq`)
    seq: u64,
}

impl Bench {
    /// CH1 alone, Lines, Run at `tdiv` seconds a division, measuring `items` (`:MEASure:ITEM`) alone.
    fn new(tdiv: f64, items: &[&str]) -> Bench {
        use crate::wave::Source;
        let c: &'static Counters = Box::leak(Box::default());
        let pipe: &'static crate::drawpipe::Pipe = Box::leak(Box::new(crate::drawpipe::Pipe::start(1, false, c)));
        let _own = crate::drawpipe::own(pipe);
        let (bytes, fb, s, p) = ten_frames();
        let decode: DecodeInto =
            Arc::new(move |b: &[u8], f: &mut Frame| crate::board::dho::hw::decode_into(b, &s, &p, 0, f));
        let shared: crate::board::HwShared = Default::default();
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        ui.m.tscale = tscales().iter().position(|&t| (t as f64 - tdiv).abs() < 1e-3 * tdiv).unwrap();
        ui.m.ch.iter_mut().enumerate().for_each(|(k, ch)| (ch.on, ch.offset) = (k == 0, 0.0));
        (ui.m.dots, ui.m.trig_level, ui.m.run) = (false.into(), 0.0, RunState::Run);
        ui.m.meas.clear();
        let (sc, cv) = (crate::scpi::Scpi::open(0), crate::gfx::Canvas::new(W, H));
        let mut b = Bench { c, pipe, _own, bytes, fb, decode, shared, ui, sc, cv, seq: 0 };
        for item in items {
            assert_eq!(b.q(&format!(":MEASure:ITEM {},CHANnel1", item)), "");
        }
        b
    }

    fn q(&mut self, line: &str) -> String {
        testkit::q(&mut self.sc, &mut self.ui, &self.cv, line)
    }

    /// The statistics' count of `item` of CH1.
    fn cnt(&mut self, item: &str) -> u64 {
        let a = self.q(&format!(":MEASure:STATistic:ITEM? CNT,{},CHANnel1", item));
        a.trim().parse::<f64>().unwrap() as u64
    }

    fn frame(&self, k: usize, seq: u64) -> Frame {
        let mut f = Frame::default();
        (self.decode)(&self.bytes[k * self.fb..(k + 1) * self.fb], &mut f);
        Frame { seq, stamp: self.ui.m.hw_stamp, ..f }
    }

    fn step(&mut self) {
        self.ui.step(1.0 / 30.0);
    }

    /// A record of the screen's own.
    fn own(&mut self) {
        self.step();
        self.seq += 1;
        let f = self.frame(0, self.seq);
        self.shared.lock().unwrap().queue.push_back(f);
        self.step();
    }

    /// A batch of ten (numbers `seq + 1 ..= seq + 10`) whose newest the view admits, handed to the workers: the
    /// workers drawn, not merged yet. `copy`: the screen's copy of the newest queued and a step taken first.
    fn batch(&mut self, copy: bool) {
        let (stamp, seq0) = (self.ui.m.hw_stamp, self.seq + 1);
        self.seq += 10;
        let newest = Frame { drawn: true, ..self.frame(9, self.seq) };
        let gen = self.pipe.admits_newest(&newest).expect("the view admits the newest");
        if copy {
            self.shared.lock().unwrap().queue.push_back(newest);
            self.step();
        }
        let feed = Feed {
            raw: Box::new(Bytes(self.bytes.clone())),
            fb: self.fb,
            first: 0,
            frames: 10,
            stamp,
            seq0,
            newest: Some((9, gen)),
            decode: self.decode.clone(),
            codes: None,
            pool: 64,
            reservation: Default::default(),
        };
        // the acquisition thread's intake of the ten, handed on with the batch
        Counters::add(&self.c.intake, 10);
        Workers::feed(self.pipe, feed);
        while self.pipe.busy() {
            std::thread::yield_now();
        }
    }

    fn measured(&self) -> u64 {
        self.c.measured.load(std::sync::atomic::Ordering::Relaxed)
    }
}

// Break it catches (ADR 0098: the screen's copy of a record the workers draw is the tap for the other readers, no
// second contribution): the newest record of a batch counted twice in the statistics, once in the workers' per-frame
// statistics and once more, or once a measurement pass, from its copy on the record path.
#[test]
fn the_newest_record_a_batch_drew_is_counted_once() {
    let mut b = Bench::new(1e-6, &["VPP"]);
    b.own();
    assert_eq!((b.cnt("VPP"), b.ui.counts.used), (1, 1), "the screen's own record");
    // a batch of ten, its newest admitted: the screen's copy first, the workers' merge a step later
    b.batch(true);
    assert_eq!(b.cnt("VPP"), 2, "the copy of the newest counts at once, as the screen measures it");
    for query in [":MEASure:ITEM? VPP,CHANnel1", ":MEASure:STATistic:ITEM? CURRent,VPP,CHANnel1"] {
        let v: f64 = b.q(query).trim().parse().unwrap();
        assert!(v.is_finite() && v > 0.0, "{}: {}", query, v);
    }
    b.step();
    // eleven frames used, each counted once: the own record, and the batch in the workers' statistics
    assert_eq!((b.cnt("VPP"), b.ui.counts.used), (11, 11), "statistics count against frames used");
    assert_eq!(b.measured(), 10, "the workers measured the batch");
    // the merge first (as when the measurement comes in the background): the copy then adds nothing
    b.batch(false);
    b.shared.lock().unwrap().queue.push_back(Frame { drawn: true, ..b.frame(9, b.seq) });
    b.step();
    assert_eq!(b.cnt("VPP"), 21, "the workers' measurement of the newest counts, its copy not again");
}

// Break it catches: the copy of the newest left out of the statistics where the workers admit it but do not measure
// it (a screen window of 3600 samples or fewer, `framestats::fold_frame`): it was then counted nowhere.
#[test]
fn an_admitted_newest_the_workers_do_not_measure_counts_from_its_copy() {
    // 200 ns/div at 1.25 GSa/s: 2500 samples in the window, drawn from the codes (`admits_newest`), not folded
    let mut b = Bench::new(200e-9, &["VPP"]);
    b.own();
    for k in 0..3u64 {
        b.batch(true);
        b.step();
        assert_eq!(b.cnt("VPP"), 2 + k, "batch {}: the copy counts", k);
    }
    assert_eq!(b.measured(), 0, "the workers measured none of the window");
}

// Break it catches: a row added in Run left out for the copy of the newest because the current rows were compared
// with the workers' measurements, and the workers measuring a batch with the rows of before (the view kept).
#[test]
fn a_row_added_in_run_counts_the_batches_after() {
    let mut b = Bench::new(1e-6, &["VMAX"]);
    b.own();
    b.batch(true);
    b.step();
    assert_eq!(b.cnt("VMAX"), 11, "before the row");
    assert_eq!(b.q(":MEASure:ITEM VPP,CHANnel1"), "");
    b.step();
    // the view admitted the newest before the new rows: its copy counts, the workers measure the nine with them
    b.batch(true);
    b.step();
    assert_eq!(b.cnt("VPP"), 10, "the first batch after the row");
    b.batch(true);
    b.step();
    assert_eq!(b.cnt("VPP"), 20, "the second");
}

// Break it catches: the workers' statistics merged right after a reset dropped (no rows yet), and the copy of the
// newest left out as well: the first batch after a reset counted nowhere.
#[test]
fn the_first_batch_after_a_reset_counts() {
    let mut b = Bench::new(1e-6, &["VPP"]);
    b.own();
    b.batch(true);
    b.step();
    assert_eq!(b.cnt("VPP"), 11);
    // a batch drawn, the reset before its merge: the merge and the next copy come with the same step. The batch was
    // fed before the reset: none of it counts after it (step 8b), the next copy does
    b.batch(true);
    assert_eq!(b.q(":MEASure:STATistic:RESet"), "");
    b.batch(true);
    assert_eq!(b.cnt("VPP"), 1, "the next copy, not the batch of before the reset");
    b.step();
    assert_eq!(b.cnt("VPP"), 10, "and that batch's other nine: each frame of it once");
}

// Break it catches (draw-pipeline plan, step 8b: results of an older statistics epoch are never folded into a newer
// one): a batch fed before a reset and merged after it counted in the statistics that start at the reset. The reset
// forgets which rows the batch's newest counted in from its copy (`Tally`), so its stale newest counted again with the
// other nine. And a batch fed after the reset counts each frame once.
#[test]
fn a_batch_fed_before_a_reset_counts_nothing_after_it() {
    let mut b = Bench::new(1e-6, &["VPP"]);
    b.own();
    b.batch(true);
    b.step();
    assert_eq!(b.cnt("VPP"), 11);
    // drawn, its copy counted, the reset before its merge
    b.batch(true);
    assert_eq!(b.cnt("VPP"), 12);
    assert_eq!(b.q(":MEASure:STATistic:RESet"), "");
    b.step();
    b.step();
    // the record shown is measured again after the reset (the record path's own count); of the batch nothing
    assert_eq!(b.cnt("VPP"), 1, "the batch of before the reset left out, its newest too");
    assert_eq!(b.ui.counts.used, 21, "it is still in the picture");
    b.batch(true);
    assert_eq!(b.cnt("VPP"), 2, "the copy of the newest of the next batch");
    b.step();
    assert_eq!(b.cnt("VPP"), 11, "and the other nine: each frame once");
}

// Break it catches: the pipe learning the new statistics epoch only at the next merge, so a batch fed after a reset
// but before that merge (SCPI and input run between steps while the acquisition keeps feeding) was dropped from the
// statistics while counted as used: ten frames counted nowhere.
#[test]
fn a_batch_fed_after_a_reset_before_the_next_merge_counts() {
    let mut b = Bench::new(1e-6, &["VPP"]);
    b.own();
    b.batch(true);
    b.step();
    assert_eq!(b.cnt("VPP"), 11);
    assert_eq!(b.q(":MEASure:STATistic:RESet"), "");
    b.batch(false);
    b.step();
    b.step();
    assert_eq!(b.cnt("VPP"), 11, "the batch's ten and the record path's one");
}

// Break it catches (review of #964): a change of the scale clears the statistics and the pipe learns the new epoch at
// once, but the hardware's settings stamp and the view move only at the next step's hold. A batch fed in that gap was
// recorded and measured under the old settings yet carried the new epoch, and its statistics were kept across the new
// view generation while its maps were left out: ten old-setting frames in the fresh statistics, none of them used.
#[test]
fn a_batch_of_the_old_settings_fed_after_a_scale_change_counts_nothing() {
    let mut b = Bench::new(1e-6, &["VPP"]);
    b.own();
    b.batch(true);
    b.step();
    assert_eq!((b.cnt("VPP"), b.ui.counts.used), (11, 11));
    assert_eq!(b.q(":CHANnel1:SCALe 0.5"), "");
    b.batch(false);
    b.step();
    b.step();
    assert_eq!((b.cnt("VPP"), b.ui.counts.used), (0, 11), "the batch of the old settings left out");
    // the newest record, of the new settings: it alone counts
    b.own();
    assert_eq!((b.cnt("VPP"), b.ui.counts.used), (1, 12), "the record of the new settings alone");
}
