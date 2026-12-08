// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The statistics epoch of the drawers' statistics (draw-pipeline plan, step 8b; `stats_epoch`): a batch's statistics
//! belong to the screen's statistics epoch it was fed in, beside the view generation its maps belong to. A clear of
//! the screen's statistics leaves out those of the batches fed before it, wherever they are on the staging path; a
//! change of the picture alone keeps them across the new view generation.

use super::*;
use crate::model::WaveId;

const W: usize = 970;
const H: usize = 448;

/// CH1 at 1 us/div, Lines, its peak-peak and mean measured on every frame.
fn measured() -> Model {
    let mut m = model(1e-6, false, false);
    m.meas = vec![(Meas::Vpp, WaveId::Ch(0)), (Meas::Vavg, WaveId::Ch(0))];
    m
}

/// The frames counted under each measurement that counted any.
fn counted(folds: &crate::framestats::Folds) -> Vec<(Meas, u64)> {
    folds.iter().filter(|x| x.1.n > 0).map(|((k, _), f)| (*k, f.n)).collect()
}

/// A batch of the ten frames of `bytes` fed and drawn by the helper alone, its maps staged; whole once the caller lets
/// it go.
fn drawn(pipe: &Pipe, bytes: &[u8], fb: usize, s: &Settings, p: &hz::Params) -> Arc<Batch> {
    let b = pipe.feed_codes(Box::new(Bytes(bytes.to_vec())), fb, 0, 10, 0, dec(s, p), None);
    let mut h = Helper::default();
    while pipe.help(&mut h) {}
    pipe.help_done(&mut h);
    b
}

fn merge(pipe: &Pipe) -> Merged {
    pipe.merge(&mut Phosphor::new(W, H), None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0))
}

// Break it catches (step 8b: results of an older statistics epoch are never folded into a newer one): a whole batch
// fed before a clear of the screen's statistics (Measure > Reset statistics: the view and its generation stay) merged
// into the statistics after it; and, of two batches folded into one set for the screen, the older epoch's statistics
// added to the newer one's or taking them away, in either order of publication.
#[test]
fn a_result_of_an_older_epoch_is_dropped() {
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let pipe = Pipe::start(0, false, fresh());
    pipe.set_view(Some(&measured()), W, H);
    pipe.set_statistics(5);
    let gen = pipe.view.lock().unwrap().gen;
    drop(drawn(&pipe, &bytes, fb, &s, &p));
    // the screen clears its statistics: the batch stays in the picture, its statistics are left out
    pipe.set_statistics(6);
    assert_eq!(pipe.view.lock().unwrap().gen, gen, "the drawing did not change");
    let d = merge(&pipe);
    assert_eq!((d.frames, counted(&d.folds)), (10, vec![]), "a batch of the epoch before");
    drop(drawn(&pipe, &bytes, fb, &s, &p));
    let d = merge(&pipe);
    assert_eq!((d.frames, counted(&d.folds)), (10, vec![(Meas::Vpp, 10), (Meas::Vavg, 10)]), "one of the epoch");
    // the older published first, the newer folded into it
    drop(drawn(&pipe, &bytes, fb, &s, &p));
    pipe.set_statistics(7);
    drop(drawn(&pipe, &bytes, fb, &s, &p));
    let d = merge(&pipe);
    assert_eq!((d.frames, counted(&d.folds)), (20, vec![(Meas::Vpp, 10), (Meas::Vavg, 10)]), "older first");
    // the newer published first, the older (drawn before, whole after it) folded into it
    let old = drawn(&pipe, &bytes, fb, &s, &p);
    pipe.set_statistics(8);
    drop(drawn(&pipe, &bytes, fb, &s, &p));
    drop(old);
    let d = merge(&pipe);
    assert_eq!((d.frames, counted(&d.folds)), (20, vec![(Meas::Vpp, 10), (Meas::Vavg, 10)]), "newer first");
    assert!(!pending(&pipe));
}

// Break it catches: a batch drawn by two drawers, one share staged in the epoch before a clear and one after (the
// drawers freeze the epoch they draw in), mixing the two epochs in the batch's statistics; the batch's statistics are
// those of the epoch it was fed in, whoever draws it when.
#[test]
fn a_batch_s_statistics_are_of_the_epoch_it_was_fed_in() {
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let pipe = Pipe::start(0, false, fresh());
    pipe.set_view(Some(&measured()), W, H);
    pipe.set_statistics(5);
    let b = pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 10, 0, dec(&s, &p), None);
    let mut first = Helper::default();
    for _ in 0..4 {
        assert!(pipe.help(&mut first));
    }
    pipe.help_done(&mut first);
    pipe.set_statistics(6);
    let mut second = Helper::default();
    while pipe.help(&mut second) {}
    pipe.help_done(&mut second);
    drop(b);
    let d = merge(&pipe);
    assert_eq!((d.frames, counted(&d.folds)), (10, vec![]), "fed before the clear: none of it counts after");
}

// Break it catches (ADR 0108: a change of the picture alone keeps the statistics): a change that makes a new view
// generation but keeps the screen's statistics (Display > Dots, a pane that resizes the plot) leaving out the
// statistics of the batches drawn under the view before it with their maps: at the merge, and where a set of the older
// view is folded into one of the newer (`fold`).
#[test]
fn a_picture_change_keeps_the_statistics() {
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let want = reference(&bytes, fb, &s, &p, &measured(), W, H).4[0].1;
    for change in ["dots", "pane"] {
        let c = fresh();
        let pipe = Pipe::start(0, false, c);
        let mut m = measured();
        pipe.set_view(Some(&m), W, H);
        pipe.set_statistics(5);
        // one whole batch published under the old view, one drawn under it and whole after the change
        drop(drawn(&pipe, &bytes, fb, &s, &p));
        let late = drawn(&pipe, &bytes, fb, &s, &p);
        let size = match change {
            "dots" => {
                m.dots = true.into();
                (W, H)
            }
            _ => (W, H - 148),
        };
        pipe.set_view(Some(&m), size.0, size.1);
        let d = pipe.merge(&mut Phosphor::new(size.0, size.1), None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0));
        assert_eq!(d.frames, 0, "{}: the maps of the old view left out", change);
        assert_eq!(counted(&d.folds), [(Meas::Vpp, 10), (Meas::Vavg, 10)], "{}: their statistics kept", change);
        let vpp = d.folds[0].1;
        assert!(vpp.min == want.min && vpp.max == want.max, "{}: {:?}", change, vpp);
        // a batch of the new view published, the one of the old view folded into it
        drop(drawn(&pipe, &bytes, fb, &s, &p));
        drop(late);
        let d = pipe.merge(&mut Phosphor::new(size.0, size.1), None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0));
        assert_eq!(d.frames, 10, "{}: the maps of the new view", change);
        assert_eq!(counted(&d.folds), [(Meas::Vpp, 20), (Meas::Vavg, 20)], "{}: the statistics of both", change);
        assert_eq!(c.by_cause().0[Cause::ObsoleteView as usize], 20, "{}", change);
        assert!(!pending(&pipe));
    }
}

// Break it catches (review of #964): a change of the settings (CH1's scale) clears the statistics at once (a new
// epoch), the view and the settings stamp move only at the next step's hold. A batch fed in between carries the new
// epoch and was drawn and measured under the old view: its statistics were kept across the new view generation, at
// the merge and where it is folded into a set of the new view, while its maps were left out. A change of the picture
// alone keeps the stamp and the statistics (`a_picture_change_keeps_the_statistics`).
#[test]
fn a_batch_of_older_settings_counts_nothing_in_the_new_epoch() {
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let c = fresh();
    let pipe = Pipe::start(0, false, c);
    let mut m = measured();
    pipe.set_view(Some(&m), W, H);
    pipe.set_statistics(5);
    let at = |stamp: u64| {
        let b = pipe.feed_codes(Box::new(Bytes(bytes.to_vec())), fb, 0, 10, stamp, dec(&s, &p), None);
        let mut h = Helper::default();
        while pipe.help(&mut h) {}
        pipe.help_done(&mut h);
        b
    };
    // the clear: the new epoch at once; one batch of the old settings published, one whole only after the hold
    pipe.set_statistics(6);
    drop(at(0));
    let late = at(0);
    // the hold: the new settings' stamp and view
    m.hw_stamp = 1;
    pipe.set_view(Some(&m), W, H);
    let d = merge(&pipe);
    assert_eq!((d.frames, counted(&d.folds)), (0, vec![]), "the batch of the old settings, at the merge");
    // a batch of the new settings published, the late one of the old settings folded into it
    drop(at(1));
    drop(late);
    let d = merge(&pipe);
    assert_eq!((d.frames, counted(&d.folds)), (10, vec![(Meas::Vpp, 10), (Meas::Vavg, 10)]), "the new settings' only");
    assert_eq!(c.by_cause().0[Cause::ObsoleteView as usize], 20);
    // and at a STOP
    pipe.set_statistics(7);
    drop(at(1));
    m.hw_stamp = 2;
    pipe.set_view(Some(&m), W, H);
    let d = pipe.commit_stopped(&mut [0; 4], &mut (0.0, 0.0));
    assert_eq!((d.frames, counted(&d.folds)), (0, vec![]), "the batch of the old settings, at the STOP");
    assert!(!pending(&pipe));
}

// Break it catches: a STOP's commit (`Pipe::commit_stopped`) folding the statistics of a whole batch fed before a
// clear of the statistics, or dropping those of a batch of the epoch.
#[test]
fn the_stopped_commit_keeps_to_the_epoch() {
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let pipe = Pipe::start(0, false, fresh());
    pipe.set_view(Some(&measured()), W, H);
    pipe.set_statistics(5);
    drop(drawn(&pipe, &bytes, fb, &s, &p));
    let d = pipe.commit_stopped(&mut [0; 4], &mut (0.0, 0.0));
    assert_eq!((d.frames, counted(&d.folds)), (10, vec![(Meas::Vpp, 10), (Meas::Vavg, 10)]));
    drop(drawn(&pipe, &bytes, fb, &s, &p));
    pipe.set_statistics(6);
    let d = pipe.commit_stopped(&mut [0; 4], &mut (0.0, 0.0));
    assert_eq!((d.frames, counted(&d.folds)), (10, vec![]));
}

// Break it catches: the screen's steps handing the workers no statistics epoch, or one that moves on a change the
// settings declare as keeping the statistics (Display > Dots), or stays on one that clears them (Reset statistics,
// CH1's scale): a reset starts a new epoch.
#[test]
fn the_screen_moves_the_epoch_where_it_clears_its_statistics() {
    use crate::ui::testkit::q;
    use crate::wave::Source;
    let pipe: &'static Pipe = Box::leak(Box::new(Pipe::start(0, false, fresh())));
    let _own = own(pipe);
    let mut ui = crate::ui::Ui::new(Source::Hw { shared: Default::default(), seen: 0 });
    ui.m.run = RunState::Run;
    let (mut sc, cv) = (crate::scpi::Scpi::open(0), crate::gfx::Canvas::new(crate::ui::W, crate::ui::H));
    let mut after = |cmd: &str| {
        assert_eq!(q(&mut sc, &mut ui, &cv, cmd), "", "{}", cmd);
        ui.step(1.0 / 30.0);
        let v = pipe.view.lock().unwrap();
        (v.gen, v.stats)
    };
    let (gen, epoch) = after(":MEASure:ITEM VPP,CHANnel1");
    // Dots is Auto by default, drawn as lines in the time domain: On is the change
    let (g, e) = after(":DISPlay:TYPE DOTS");
    assert!(g > gen && e == epoch, "Dots: a new view, the same epoch: {:?}", (gen, g, epoch, e));
    let (g2, e) = after(":MEASure:STATistic:RESet");
    assert!(g2 == g && e > epoch, "Reset statistics: the same view, a new epoch: {:?}", (g, g2, epoch, e));
    let (g3, e2) = after(":CHANnel1:SCALe 2");
    assert!(g3 > g && e2 > e, "CH1's scale: a new view and epoch: {:?}", (g, g3, e, e2));
}
