// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The whole-batch barrier (draw-pipeline plan, step 3c) through the screen's steps (`Ui::step`) with a pipe and
//! counters of its own: a batch shows whole or not at all, and STOP commits the whole batches of the view it stopped
//! at.

use super::*;

// Break it catches (the maintainer's decision for step 3c: STOP with a complete same-mapping batch commits it): a whole
// batch drawn before the STOP left out as an obsolete view instead of counted used, a batch half drawn at the STOP
// committed when it is whole after it, or either left in flight at rest.
#[test]
fn stop_commits_the_whole_batches_of_the_view_it_stopped_at() {
    use crate::wave::Source;
    let c = fresh();
    let pipe: &'static Pipe = Box::leak(Box::new(Pipe::start(0, false, c)));
    let _own = own(pipe);
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let shared: crate::board::HwShared = Default::default();
    let mut ui = crate::ui::Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let m = model(1e-6, false, false);
    (ui.m.tscale, ui.m.ch, ui.m.trig_level, ui.m.run) = (m.tscale, m.ch.clone(), 0.0, RunState::Run);
    let queue = |stamp| {
        let mut newest = Frame::default();
        dec(&s, &p)(&bytes[9 * fb..], &mut newest);
        shared.lock().unwrap().queue.push_back(Frame { stamp, ..newest });
    };
    let feed = |ui: &crate::ui::Ui| {
        pipe.feed_codes(Box::new(Bytes(bytes[..9 * fb].to_vec())), fb, 0, 9, ui.m.hw_stamp, dec(&s, &p), None)
    };
    let obsolete = || c.by_cause().0[Cause::ObsoleteView as usize];
    let held = || c.unclaimed.load(Ordering::Relaxed) + c.drawing.load(Ordering::Relaxed);
    queue(ui.m.hw_stamp);
    ui.step(1.0 / 30.0);
    assert!(pipe.accepting() && ui.counts.used == 1, "the first record shown, the view published");
    // STOP: the step waits for the thread's final frame, which answers it (`Shared::final_ack`)
    ui.m.run = RunState::Stop;
    ui.step(1.0 / 30.0);
    {
        let mut g = shared.lock().unwrap();
        (g.hold, g.final_ack) = (true, g.final_req);
    }
    // the step that takes the answer still merges: the last live step
    ui.step(1.0 / 30.0);
    // meanwhile one batch became whole, another is half drawn (its maps staged, the rest with a drawer)
    let mut hp = Helper::default();
    let whole = feed(&ui);
    while pipe.help(&mut hp) {}
    drop(whole);
    let half = feed(&ui);
    for _ in 0..4 {
        assert!(pipe.help(&mut hp));
    }
    pipe.help_done(&mut hp);
    // the first stopped step: the whole batch committed, used, not drawn; the half one stays in flight
    let (used, wfm, edges) = (ui.counts.used, ui.counts.wfm_total, ui.fast.edges.iter().sum::<u64>());
    ui.step(1.0 / 30.0);
    assert_eq!((ui.counts.used - used, obsolete(), held()), (9, 0, 9), "the whole batch committed at the STOP");
    assert_eq!(ui.counts.wfm_total - wfm, 9, "the waveform total follows");
    assert_eq!(ui.fast.edges.iter().sum::<u64>() - edges, 9, "their trigger statistics reach the stat line");
    // the half batch whole after the STOP: left out by the next stopped step
    while pipe.help(&mut hp) {}
    drop(half);
    ui.step(1.0 / 30.0);
    assert_eq!((ui.counts.used - used, obsolete(), held()), (9, 9, 0), "whole after the STOP: left out");
}

// Break it catches (draw-pipeline plan, step 3c: hold a same-view picture, a batch in one picture): a screen step that
// shows part of a batch while the rest is still drawn (the picture renewed and the newest batch split across two
// pictures), or one that clears the picture without a whole batch to show.
#[test]
fn a_step_shows_a_batch_whole_or_holds_its_picture() {
    use crate::wave::Source;
    let c = fresh();
    let pipe: &'static Pipe = Box::leak(Box::new(Pipe::start(0, false, c)));
    let _own = own(pipe);
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let shared: crate::board::HwShared = Default::default();
    let mut ui = crate::ui::Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let m = model(1e-6, false, false);
    (ui.m.tscale, ui.m.ch, ui.m.trig_level, ui.m.run) = (m.tscale, m.ch.clone(), 0.0, RunState::Run);
    // minimum persistence: a step with a batch shows that batch alone
    ui.m.persist = 0;
    let mut newest = Frame::default();
    dec(&s, &p)(&bytes[9 * fb..], &mut newest);
    shared.lock().unwrap().queue.push_back(Frame { stamp: ui.m.hw_stamp, ..newest });
    ui.step(1.0 / 30.0);
    let own = ui.ph.map[0].clone();
    assert!(own.iter().any(|&x| x > 0), "a record of the screen's own");
    // half a batch drawn and staged: the step holds the picture it has
    let b = pipe.feed_codes(Box::new(Bytes(bytes[..9 * fb].to_vec())), fb, 0, 9, ui.m.hw_stamp, dec(&s, &p), None);
    let mut hp = Helper::default();
    for _ in 0..5 {
        assert!(pipe.help(&mut hp));
    }
    pipe.help_done(&mut hp);
    ui.step(1.0 / 30.0);
    assert!(ui.ph.map[0] == own, "the picture held while the batch is drawn");
    // the batch whole: the next step shows all of it, alone
    while pipe.help(&mut hp) {}
    drop(b);
    ui.step(1.0 / 30.0);
    let (want, ..) = reference(&bytes[..9 * fb], fb, &s, &p, &ui.m, ui.ph.w, ui.ph.h);
    assert!(ui.ph.map[0] == want.map[0], "the picture is the whole batch's");
    assert_eq!(ui.counts.used, 10);
}

// Break it catches (review of #952, round two: a record session neither merged nor discarded): while a record session
// runs with RUN on, the hardware's view stayed published, the drawers kept publishing whole batches, and no step took
// them, so the set for the screen grew with each one. A session's step takes the view back (the acquisition thread
// queues its frames, no batch is admitted to the drawers) and leaves out what they still hand on, each step.
#[test]
fn a_record_session_leaves_out_what_the_drawers_publish() {
    use crate::wave::Source;
    let c = fresh();
    let pipe: &'static Pipe = Box::leak(Box::new(Pipe::start(0, false, c)));
    let _own = own(pipe);
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let shared: crate::board::HwShared = Default::default();
    let mut ui = crate::ui::Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let m = model(1e-6, false, false);
    (ui.m.tscale, ui.m.ch, ui.m.trig_level, ui.m.run) = (m.tscale, m.ch.clone(), 0.0, RunState::Run);
    let mut newest = Frame::default();
    dec(&s, &p)(&bytes[9 * fb..], &mut newest);
    shared.lock().unwrap().queue.push_back(Frame { stamp: ui.m.hw_stamp, ..newest });
    ui.step(1.0 / 30.0);
    assert!(pipe.accepting(), "the view published");
    let obsolete = || c.by_cause().0[Cause::ObsoleteView as usize];
    let held = || Mail::lock(&pipe.mail).full.as_ref().map_or(0, |a| a.batches);
    let mut hp = Helper::default();
    let publish = |hp: &mut Helper, stamp| {
        let b = pipe.feed_codes(Box::new(Bytes(bytes[..9 * fb].to_vec())), fb, 0, 9, stamp, dec(&s, &p), None);
        while pipe.help(hp) {}
        drop(b);
    };
    // the session starts with RUN on: a batch the drawers published meanwhile is left out by its first step
    ui.sim_session_for_tests();
    assert!(ui.record_mode());
    publish(&mut hp, ui.m.hw_stamp);
    assert_eq!(held(), 1);
    ui.step(1.0 / 30.0);
    assert_eq!((held(), obsolete()), (0, 9), "left out by the session's step");
    assert!(!pipe.accepting(), "no view for the drawers while the session runs");
    // a batch handed on later (fed before the view went) is left out by the next step: nothing accumulates
    for k in 1..=3 {
        publish(&mut hp, ui.m.hw_stamp);
        ui.step(1.0 / 30.0);
        assert_eq!((held(), obsolete()), (0, 9 + 9 * k), "step {}", k);
    }
}
