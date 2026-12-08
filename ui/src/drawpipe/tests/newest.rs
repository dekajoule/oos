// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The newest record the deposit workers draw inside its batch (draw-pipeline plan, step 2a) through the screen's
//! steps (`Ui::step`) with a pipe and counters of its own: the picture held until their merge, the merge, and STOP's
//! read again of that record.

use super::*;
use crate::stages::Picture;

// Break it catches (review of step 2a; unit 2026-12-08): the screen's copy of a record the workers draw renewing the
// picture before their merge brings it without drawing it (with minimum persistence a blank step, or an aged one); under
// minimum persistence and one channel the copy not standing in for its batch while the workers still draw it (a kept,
// late step), or counted, or its trigger statistics counted besides the batch's; with two channels the copy drawn as
// the stand-in (it costs records a second per channel, unit 2026-12-08); under a longer persistence the copy drawn
// besides its batch (twice in the picture); the merge one step later not shown or not counted, and STOP's read again of
// that record counted once more. One event order: the copy is taken one screen step before the batch is drawn and
// handed on.
#[test]
fn a_batch_merged_a_step_after_its_newest_keeps_the_picture_until_it_shows() {
    for (persist, two) in [(0, false), (0, true), (PERSIST.len() - 1, false)] {
        merged_a_step_after_its_newest(persist, two);
    }
}

fn merged_a_step_after_its_newest(persist: usize, two: bool) {
    use crate::wave::Source;
    let c = fresh();
    let pipe: &'static Pipe = Box::leak(Box::new(Pipe::start(0, false, c)));
    let _own = own(pipe);
    let (bytes, fb, s, p) = batch(10, 12_512, two);
    let shared: crate::board::HwShared = Default::default();
    let mut ui = crate::ui::Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let m = model(1e-6, two, false);
    (ui.m.tscale, ui.m.ch, ui.m.dots, ui.m.trig_level, ui.m.run) = (m.tscale, m.ch.clone(), m.dots, 0.0, RunState::Run);
    ui.m.persist = persist;
    let minimum = PERSIST[persist].1 == 0.0;
    let stand_in = minimum && !two;
    let persist = (persist, two);
    let decode = dec(&s, &p);
    let frame = |k: usize, seq| {
        let mut f = Frame::default();
        decode(&bytes[k * fb..(k + 1) * fb], &mut f);
        Frame { seq, ..f }
    };
    let step = |ui: &mut crate::ui::Ui| ui.step(1.0 / 30.0);
    let queue = |f: Frame| shared.lock().unwrap().queue.push_back(f);
    // a record of the screen's own: the picture held
    step(&mut ui);
    queue(Frame { stamp: ui.m.hw_stamp, ..frame(0, 1) });
    step(&mut ui);
    let chs = if two { 2 } else { 1 };
    let held: Vec<Vec<u16>> = ui.ph.map[..chs].to_vec();
    assert!(held.iter().all(|h| h.iter().any(|&x| x > 0)) && ui.counts.used == 1, "a record of its own drawn");
    // a batch of ten, its newest admitted under the view's generation: its marked copy queued, the batch not drawn
    let stamp = ui.m.hw_stamp;
    let gen = pipe.admits_newest(&Frame { stamp, ..frame(9, 11) }).expect("the view admits the newest");
    pipe.declare_pool(TEST_POOL);
    Counters::add(&c.intake, 10);
    let raw = Box::new(Bytes(bytes.clone()));
    let b = pipe.feed_batch(raw, (fb, 0, 10, stamp, 2), Some((9, gen)), dec(&s, &p), None).expect("room");
    queue(Frame { stamp, drawn: true, ..frame(9, 11) });
    let (records, edges) = (ui.counts.records, ui.fast.edges);
    step(&mut ui);
    assert_eq!(ui.counts.records, records + 1, "the copy is the record for its readers");
    assert_eq!(ui.fast.edges, edges, "{:?}: counted with the batch", persist);
    if stand_in {
        let mut alone = crate::wave::Phosphor::new(ui.ph.w, ui.ph.h);
        draw_frame(&mut alone, &ui.m, &frame(9, 11), None);
        assert!(ui.ph.map[0] == alone.map[0], "the copy stands in for its batch, on a picture replaced");
        assert_eq!((ui.counts.used, ui.counts.picture), (1, Some(Picture::New)));
    } else {
        assert!(ui.ph.map[..chs] == held[..], "{:?}: the picture held stays until the merge", persist);
        assert_eq!((ui.counts.used, ui.counts.picture), (1, Some(Picture::Late)), "{:?}", persist);
    }
    // one screen step later: the batch drawn and handed on, the merge shows it, its newest included
    let mut hp = Helper::default();
    while pipe.help(&mut hp) {}
    pipe.help_done(&mut hp);
    drop(b);
    step(&mut ui);
    let (mut want, ..) = reference(&bytes, fb, &s, &p, &ui.m, ui.ph.w, ui.ph.h);
    if !minimum {
        // the batch added to the picture held, its newest once
        for (w, h) in want.map.iter_mut().zip(&held) {
            for (x, &h) in w.iter_mut().zip(h) {
                *x = x.saturating_add(h);
            }
        }
    }
    assert!(ui.ph.map[..chs] == want.map[..chs], "{:?}: the picture is the batch's", persist);
    assert_eq!((ui.counts.used, ui.counts.picture), (11, Some(Picture::New)));
    // STOP's read again of the newest (its own number 12, the batch's 11): no use, a picture kept
    ui.m.run = RunState::Stop;
    step(&mut ui);
    {
        let mut g = shared.lock().unwrap();
        g.queue.push_back(Frame { stamp: ui.m.hw_stamp, reread: true, origin: Some(11), ..frame(9, 12) });
        g.final_ack = g.final_req;
    }
    let records = ui.counts.records;
    step(&mut ui);
    assert_eq!(ui.counts.records, records + 1, "the read again is the record");
    assert_eq!((ui.counts.used, ui.counts.picture), (11, Some(Picture::NoBatch)));
    // eleven acquired: used, or left out or held by the queue or the workers
    let g = shared.lock().unwrap();
    let workers = c.by_cause().1
        + c.intake.load(Ordering::Relaxed)
        + c.unclaimed.load(Ordering::Relaxed)
        + c.drawing.load(Ordering::Relaxed);
    assert_eq!((ui.counts.used, g.dropped + g.queued() + workers), (11, 0));
}
