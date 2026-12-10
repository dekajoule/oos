// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The checks of ADR 0118 (by default up to 128 frames, `acq.frame0 = steady` for every batch, `acq.frame0 = drop`
//! the way back): frames 0 and 1 of a long batch whose settings stand get the edge checks of a short batch instead of
//! being left out unseen (issue #5, #220; docs/protocols/acquisition-start.md, "Frames 0 and 1 of a batch"). The
//! rules, the switch, and the batch decoded on the acquisition thread of the simulated unit (ADR 0053); the batch the
//! deposit workers take is in `grant_tests`.

use super::batch::{read_whole, BatchRun};
use super::liverun::SimPort;
use super::plan::{
    self, batch_plan, frame0_check_wanted, frame0_drop, frame0_left_out, frame1_left_out_unseen, judged_as,
    steady_most, steady_size, Edge, FRAME0_CHECK_MAX_FRAMES, FRAME0_DROP, FRAME0_KEEP, FRAME0_STEADY, STEADY_MOST,
};
use super::{port::Hw, settings, Loop};
use crate::board::{lock, HwShared, Shared};
use crate::model::Model;
use oos_hal::dho::seq::Settings;
use oos_hal::dho::sim::{unit, Scene, View};
use std::sync::{Arc, Mutex};

// Break it catches: a long batch judged as a short one without the switch, or with it frames 0 and 1 kept off the
// trigger point, or a short batch judged otherwise than before.
#[test]
fn a_long_batch_whose_settings_stand_is_judged_as_a_short_one() {
    let long = FRAME0_CHECK_MAX_FRAMES + 1;
    for avail in [long, 21, 1000] {
        assert_eq!(judged_as(avail, false), avail, "{} frames: as before", avail);
        let j = judged_as(avail, true);
        assert_eq!(j, FRAME0_CHECK_MAX_FRAMES, "{} frames, settings standing", avail);
        // the edge checks decide, frame 1 is not left out unseen
        assert!(frame0_check_wanted(j, true, 1000) && !frame1_left_out_unseen(j, true), "{} frames", avail);
        assert!(!frame0_left_out(j, true, Some(Edge::At)), "{} frames: its edge at the trigger point, kept", avail);
        assert!(frame0_left_out(j, true, Some(Edge::Off)), "{} frames: off the trigger point, left out", avail);
        // without the edge check: left out (a trigger the check cannot judge is never judged as a short batch)
        assert!(frame0_left_out(j, true, Some(Edge::Unchecked)) && frame0_left_out(j, true, None));
        // as before without the switch
        assert!(frame0_left_out(avail, true, Some(Edge::At)) && frame1_left_out_unseen(avail, true));
    }
    for small in 1..=FRAME0_CHECK_MAX_FRAMES {
        assert_eq!(judged_as(small, true), small, "{} frames: a short batch is judged as before", small);
    }
}

// Break it catches (ADR 0118): the default off again or without its bound, the bound moved off 128 frames, the way back
// read from another key or value, `acq.frame0 = steady` (all sizes) or `keep` taken for it, or `acq.read_lead` leaving
// unread the frames a check needs.
#[test]
fn the_checks_hold_for_batches_up_to_128_frames_by_default_all_with_steady_none_with_drop() {
    for f in [&FRAME0_DROP, &FRAME0_STEADY] {
        f.check_both_files();
    }
    let conf = |v: &str| format!("acq.frame0 = {}\n", v);
    assert!(
        !FRAME0_DROP.of(None, "") && !FRAME0_DROP.of(None, &conf("steady")) && !FRAME0_DROP.of(None, &conf("keep"))
    );
    assert!(FRAME0_DROP.of(None, &conf("drop")) && !FRAME0_KEEP.of(None, &conf("drop")));
    assert!(FRAME0_STEADY.of(None, &conf("steady")) && !FRAME0_STEADY.of(None, ""));
    // the default: the rule of #5 stays on (`frame0_drop`), the checks for batches of up to 128 frames
    assert!(frame0_drop(), "the rule of #5 is on by default");
    assert_eq!((steady_most(), STEADY_MOST), (128, 128), "by default up to 128 frames");
    assert!(steady_size(127) && steady_size(128) && !steady_size(129), "the bound by default");
    plan::force_frame0_steady(Some(true));
    assert!(steady_size(129) && steady_size(1000), "acq.frame0 = steady: every batch");
    plan::force_frame0_steady(Some(false));
    assert!(!steady_size(5) && steady_most() == 0, "acq.frame0 = drop: none");
    let s = settings(&Model::default(), false);
    let p = oos_hal::dho::seq::record_geometry(&s).unwrap();
    plan::force_read_lead(Some(true));
    assert!(batch_plan(&s, &p).lead_unread, "with acq.frame0 = drop acq.read_lead leaves frames 0 and 1 unread");
    // whatever the frames planned (1 ch 100 us/div plans 447 and records some 13 a batch), by default and with
    // `steady` every batch is read whole, as its frames 0 and 1 may be checked
    let mut slow = Model::default();
    for (c, ch) in slow.ch.iter_mut().enumerate() {
        ch.on = c == 0;
    }
    slow.tscale = crate::model::tscales().iter().position(|&t| (t - 1e-4).abs() < 1e-7).expect("100 us/div");
    let s2 = settings(&slow, false);
    let p2 = oos_hal::dho::seq::record_geometry(&s2).unwrap();
    plan::force_frame0_steady(Some(false));
    assert!(batch_plan(&s2, &p2).lead_unread, "acq.frame0 = drop: acq.read_lead acts");
    let planned = [batch_plan(&s, &p).frames, batch_plan(&s2, &p2).frames];
    assert!(planned.iter().any(|&f| f as usize > STEADY_MOST), "a batch planned over the bound: {:?}", planned);
    for steady in [None, Some(true)] {
        plan::force_frame0_steady(steady);
        for (s, p) in [(&s, &p), (&s2, &p2)] {
            let b = batch_plan(s, p);
            assert!(!b.lead_unread, "{:?}, {} frames planned: read whole for the checks", steady, b.frames);
        }
    }
    plan::force_frame0_steady(None);
    plan::force_read_lead(None);
}

/// The loop on the simulated unit with CH1 alone at the default time base, the trigger at 0 V on CH1 (`ac`: AC coupled,
/// which the edge check cannot judge), and a 100 kHz square rising through 0 V at every trigger instant (`flat`: 0 V
/// throughout), no deposit workers.
fn fixture(flat: bool, ac: bool) -> Loop<SimPort> {
    plan::force_prearm(Some(false));
    // raw batches: the frames these tests count, not the pairs
    crate::board::policy::compress::force(Some(false));
    let mut m = Model::default();
    for (c, ch) in m.ch.iter_mut().enumerate() {
        ch.on = c == 0;
    }
    m.trig_level = 0.0;
    if ac {
        m.trig_coup = crate::model::TrigCoup::Ac;
    }
    let want = settings(&m, false);
    let p = oos_hal::dho::seq::record_geometry(&want).unwrap();
    let period: i128 = 50_000_000_000;
    let volts: Box<dyn Fn(usize, f64) -> f64> = match flat {
        true => Box::new(|_, _| 0.0),
        false => Box::new(|_, t| 0.5 * (2.0 * std::f64::consts::PI * 1e5 * t).sin().signum()),
    };
    let scene = Scene {
        volts,
        la: None,
        first_fs: period,
        period_fs: Some(period),
        auto_fs: None,
        view: View {
            cal: std::array::from_fn(|c| (want.ch[c].scale, want.ch[c].offset)),
            dot_fs: p.dot_fs as i128,
            pre: p.pre,
            post: p.post,
        },
    };
    let (_, bar, c2h, clock) = unit(scene);
    let hw = Hw { bar, c2h, clock, afe: None, lines: Default::default(), port: SimPort(None) };
    let out: HwShared = Arc::new(Mutex::new(Shared { want: Some(want.clone()), ..Default::default() }));
    Loop::new(hw, want.mask, false, "/nonexistent".into(), out)
}

/// The frames the batch of one pass left out by the acquisition's checks (`Cause::Filtered`), and the numbers of the
/// frames it queued.
fn pass(l: &mut Loop<SimPort>, c: &crate::board::pipe::Counters) -> (u64, Vec<u64>) {
    let before = c.by_cause().0[2];
    lock(&l.out).queue.clear();
    l.pass();
    let seqs = lock(&l.out).queue.iter().map(|f| f.seq).collect();
    (c.by_cause().0[2] - before, seqs)
}

// Break it catches: on the thread's own decode path (no deposit workers) frames 0 and 1 of a long batch still left out
// unseen with the switch on and the settings standing, kept in the first batch after a change, kept off the trigger
// point, or numbered otherwise than the frames after them.
#[test]
fn a_long_batch_decoded_on_the_thread_keeps_frames_0_and_1_at_the_trigger_point_with_acq_frame0_steady() {
    let _workers = crate::drawpipe::keep_out();
    let run = |steady: bool, flat: bool, ac: bool| {
        plan::force_frame0_steady(Some(steady));
        let mut l = fixture(flat, ac);
        let c: &'static crate::board::pipe::Counters = Box::leak(Box::default());
        l.batch.counters = c;
        let passes: Vec<(u64, Vec<u64>)> = (0..3).map(|_| pass(&mut l, c)).collect();
        let count = l.batch.fresh.as_ref().expect("a batch read").2 as u64;
        assert!(count > FRAME0_CHECK_MAX_FRAMES as u64, "a long batch: {}", count);
        plan::force_frame0_steady(None);
        plan::force_prearm(None);
        crate::board::policy::compress::force(None);
        (passes, count)
    };
    let (off, n) = run(false, false, false);
    assert!(off.iter().all(|(left, _)| *left == 2), "acq.frame0 off: two left out of every batch: {:?}", off);
    let (on, n_on) = run(true, false, false);
    assert_eq!(on[0].0, 2, "the first batch of the settings as before");
    assert!(on[1..].iter().all(|(left, _)| *left == 0), "settings standing: none left out: {:?}", on);
    // the frames kept are numbered on from the batch before: the third batch's queue holds every number of it
    let last = &on[2].1;
    assert_eq!(last.len() as u64, n_on, "every frame of the batch queued");
    assert!(last.windows(2).all(|w| w[1] == w[0] + 1), "numbered one after the other: {:?}", last);
    assert_eq!(n, n_on, "the same batch size either way");
    // without edges the checks leave them out as before
    let (flat, _) = run(true, true, false);
    assert!(flat.iter().all(|(left, _)| *left == 2), "off the trigger point: left out: {:?}", flat);
    // a trigger the check cannot judge (AC coupling): the rule of #5 for the whole batch, frame 1 not kept unchecked
    let (ac, _) = run(true, false, true);
    assert!(ac.iter().all(|(left, _)| *left == 2), "a trigger not checked: both left out: {:?}", ac);
}

// Break it catches: a batch judged as standing after a new stamp (a RUN after a STOP is a new acquisition, #1086, its
// frame 0 recorded before the STOP) or new settings, where the batch before was of other settings, after the same
// settings configured again (as the self-calibration and a recovery do), or after a stop of an armed range (the
// generator's or a measurement's job between two batches; review of #1120).
#[test]
fn a_new_stamp_new_settings_a_configuration_or_a_disarm_start_acq_frame0_steady_over() {
    let _workers = crate::drawpipe::keep_out();
    plan::force_frame0_steady(Some(true));
    let mut l = fixture(false, false);
    let c: &'static crate::board::pipe::Counters = Box::leak(Box::default());
    l.batch.counters = c;
    let left = |l: &mut Loop<SimPort>| (0..2).map(|_| pass(l, c).0).collect::<Vec<_>>();
    assert_eq!(left(&mut l), vec![2, 0], "the settings stand from the second batch");
    lock(&l.out).stamp += 1;
    assert_eq!(left(&mut l), vec![2, 0], "a new stamp, the same settings");
    {
        let mut g = lock(&l.out);
        let want = g.want.as_mut().expect("settings");
        want.level += 0.01;
        g.stamp += 1;
    }
    assert_eq!(left(&mut l), vec![2, 0], "new settings");
    l.batch.stood = Some((lock(&l.out).stamp, l.armed.stops));
    l.batch.read_with = None;
    assert_eq!(left(&mut l), vec![2, 0], "the batch before was not of these settings");
    let configs = l.config.configs;
    l.config.current = None;
    assert_eq!(left(&mut l), vec![2, 0], "the same settings configured again");
    assert_eq!(l.config.configs, configs + 1, "configured once more");
    // a batch armed ahead, then stopped before its read
    plan::force_prearm(Some(true));
    assert_eq!(left(&mut l), vec![0, 0], "armed ahead, the settings still stand");
    assert!(l.armed.is_some(), "the next batch is armed ahead");
    let stops = l.armed.stops;
    plan::disarm(&mut l.armed, &mut l.state, &mut l.bar, &mut l.c2h, &mut l.clock);
    assert_eq!(l.armed.stops, stops + 1, "a stop of the armed range");
    assert_eq!(left(&mut l), vec![2, 0], "after a stop of an armed range");
    plan::force_frame0_steady(None);
    plan::force_prearm(None);
    crate::board::policy::compress::force(None);
}

// Break it catches (review of #1120): a batch not read whole (fewer frames read than it recorded, none, or one frame
// of a hardware average) taken as one the next batch's settings stand on, or a batch with the mask or zone unit judged
// as standing.
#[test]
fn only_a_batch_read_whole_and_without_the_mask_or_zone_unit_stands() {
    assert!(read_whole(8, 8, false), "every frame read");
    assert!(!read_whole(8, 7, false) && !read_whole(0, 0, false), "a short read, or none");
    assert!(!read_whole(8, 8, true), "the hardware average");
    plan::force_frame0_steady(Some(true));
    let s = settings(&Model::default(), false);
    let mut run = BatchRun::default();
    (run.stood, run.read_with) = (Some((7, 3)), Some(Settings { frames: 0, ..s.clone() }));
    assert!(run.stands(&s, (7, 3)), "the same stamp, stops and settings");
    assert!(!run.stands(&s, (7, 4)) && !run.stands(&s, (8, 3)), "a stop of an armed range, a new stamp");
    let mask = oos_hal::dho::seq::HwMask {
        ch: 0,
        lo: vec![],
        hi: vec![],
        stop_on_fail: false,
        clear: 0,
        map: oos_hal::dho::mask::Map::default(),
    };
    let zone = oos_hal::dho::seq::HwZone { ch: 0, zones: vec![], clear: 0, map: oos_hal::dho::mask::Map::default() };
    for b in [Settings { hwmask: Some(mask), ..s.clone() }, Settings { hwzone: Some(zone), ..s.clone() }] {
        run.read_with = Some(Settings { frames: 0, ..b.clone() });
        assert!(!run.stands(&b, (7, 3)), "the mask or zone unit judges the frames as the FPGA plays them");
    }
    run.read_with = Some(Settings { frames: 0, single: true, ..s.clone() });
    assert!(!run.stands(&Settings { single: true, ..s.clone() }, (7, 3)), "SINGLE");
    plan::force_frame0_steady(Some(false));
    run.read_with = Some(Settings { frames: 0, ..s.clone() });
    assert!(!run.stands(&s, (7, 3)), "acq.frame0 = drop");
    plan::force_frame0_steady(None);
}
