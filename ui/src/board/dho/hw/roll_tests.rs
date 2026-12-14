// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Roll queue and STOP regressions on the simulated unit, with its virtual clock (ADR 0053).

use super::{liverun::SimPort, port::Hw, Loop};
use crate::board::{lock, HwShared, Shared, Slow};
use crate::model::*;
use oos_hal::dho::bus::Bus;
use oos_hal::dho::sim::{unit, Event, Scene, Unit, View};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

fn fixture(mode: Slow, la: bool) -> (Loop<SimPort>, Rc<RefCell<Unit>>) {
    let mut m = Model {
        tscale: tscales().iter().position(|&t| t == 0.2).expect("200 ms/div"),
        trig_mode: TrigMode::Single,
        ..Default::default()
    };
    m.ch.iter_mut().for_each(|c| c.on = true);
    m.la.on = la;
    let s = super::settings(&m, false);
    let p = oos_hal::dho::seq::record_geometry(&s).unwrap();
    let scene = Scene {
        volts: Box::new(|c, _| 0.1 * (c + 1) as f64),
        la: la.then(|| Box::new(|_| 0x1234u16) as Box<dyn Fn(f64) -> u16>),
        first_fs: 0,
        period_fs: None,
        auto_fs: None,
        view: View {
            cal: std::array::from_fn(|c| (s.ch[c].scale, s.ch[c].offset)),
            dot_fs: p.dot_fs as i128,
            pre: p.pre,
            post: p.post,
        },
    };
    let (u, bar, c2h, clock) = unit(scene);
    let out: HwShared = Arc::new(Mutex::new(Shared { want: Some(s.clone()), slow: mode, ..Default::default() }));
    let hw = Hw { bar, c2h, afe: None, lines: Default::default(), clock, port: SimPort(None) };
    (Loop::new(hw, s.mask, false, "/nonexistent".into(), out), u)
}

fn tick(l: &mut Loop<SimPort>, u: &Rc<RefCell<Unit>>) {
    u.borrow_mut().pass_us(40_000);
    l.pass();
}

// A full roll frame is nonpartial, but must never acquire scan's complete-sweep retention policy.
#[test]
fn roll_replaces_full_snapshots_with_one_four_channel_screen() {
    let (mut l, u) = fixture(Slow::Roll, false);
    let mut previous = 0;
    for _ in 0..140 {
        tick(&mut l, &u);
        let g = lock(&l.out);
        assert!(g.queue.len() <= 1, "roll queue grew at sequence {}", g.frame.seq);
        if g.frame.seq != previous {
            assert_eq!(g.queue.front().expect("new roll snapshot").seq, g.frame.seq);
            previous = g.frame.seq;
        }
    }
    let g = lock(&l.out);
    assert!(!g.frame.partial && g.frame.ch.iter().all(|c| !c.is_empty()));
    assert!(previous > 1, "roll published several snapshots");
}

// SINGLE's UI raises hold when the first full screen arrives. An idle consumer must stop the producer too.
#[test]
fn roll_single_stop_stops_the_stream_and_rearm_discards_old_analog_and_la() {
    let (mut l, u) = fixture(Slow::Roll, true);
    for _ in 0..100 {
        tick(&mut l, &u);
    }
    assert!(!lock(&l.out).frame.partial);
    let seq = l.n;
    let produces_chunks = |e: &Event| matches!(e, Event::Chunks { .. });
    assert!(u.borrow().trace.iter().any(produces_chunks), "roll produced chunks before STOP");
    let trace_at = u.borrow().trace.len();
    lock(&l.out).hold = true;
    l.pass();
    for _ in 0..400 {
        tick(&mut l, &u);
    }
    assert_eq!(l.n, seq, "no publications while stopped");
    assert_eq!(lock(&l.out).frame.seq, seq, "STOP retains the displayed record");
    assert_eq!(lock(&l.out).queue.len(), 1);
    assert_eq!(lock(&l.out).queue.back().unwrap().seq, seq, "STOP retains the latest queued snapshot");
    assert!(!u.borrow().trace[trace_at..].iter().any(produces_chunks), "producer stopped on hold");
    assert!(!u.borrow().trace[trace_at..].iter().any(|e| matches!(e, Event::Stream { .. })), "no DMA while held");
    {
        let mut g = lock(&l.out);
        (g.hold, g.rearm) = (false, true);
    }
    {
        let mut u = u.borrow_mut();
        u.scene.volts = Box::new(|c, _| -0.1 * (c + 1) as f64);
        u.scene.la = Some(Box::new(|_| 0xabcd));
    }
    for _ in 0..3 {
        tick(&mut l, &u);
    }
    let g = lock(&l.out);
    assert!(!g.rearm && g.frame.partial && g.frame.seq > seq);
    assert!(g.frame.ch.iter().all(|v| !v.is_empty() && v.iter().all(|&x| x < 0.0)));
    let words = &g.frame.la.as_ref().expect("LA record").words;
    assert!(!words.is_empty() && words.iter().all(|&w| w == 0xabcd));
    drop(g);
    // Another SINGLE while rolling must also discard the current stream, without needing a STOP first.
    lock(&l.out).rearm = true;
    u.borrow_mut().scene.volts = Box::new(|_, _| 0.25);
    u.borrow_mut().scene.la = Some(Box::new(|_| 0x5678));
    for _ in 0..3 {
        tick(&mut l, &u);
    }
    let g = lock(&l.out);
    assert!(g.frame.ch.iter().all(|v| !v.is_empty() && v.iter().all(|&x| x > 0.0)));
    assert!(g.frame.la.as_ref().expect("fresh LA record").words.iter().all(|&w| w == 0x5678));
}

// Empty polls publish overlapping pictures, without counting them as newly acquired or decoded frames.
#[test]
fn empty_roll_ticks_replace_the_snapshot_without_counting_frames() {
    let (mut l, u) = fixture(Slow::Roll, false);
    for _ in 0..100 {
        tick(&mut l, &u);
    }
    // Stop only the simulated FPGA, leaving SlowRun's full ring intact. All subsequent fill reads are empty.
    l.bar.apply(&oos_hal::dho::roll::stop(&mut l.state.sh));
    let before = lock(&l.out).frame.clone();
    let decoded = lock(&l.out).decoded;
    for _ in 0..100 {
        tick(&mut l, &u);
    }
    let g = lock(&l.out);
    assert_eq!(g.frame.ch, before.ch);
    assert_eq!(g.frame.seq, before.seq + 100);
    assert_eq!(g.decoded, decoded);
    assert_eq!(g.queue.len(), 1);
}

// The next partial scan picture must preserve the complete sweep ahead of it, unlike overlapping roll snapshots.
#[test]
fn scan_keeps_the_complete_sweep_before_the_next_partial_picture() {
    let (mut l, u) = fixture(Slow::Scan { delay: 0.0, single: false }, false);
    for _ in 0..100 {
        tick(&mut l, &u);
        if lock(&l.out).queue.back().is_some_and(|f| !f.partial) {
            break;
        }
    }
    let complete = lock(&l.out).queue.back().expect("a completed sweep").seq;
    assert!(!lock(&l.out).queue.back().expect("a completed sweep").partial);
    tick(&mut l, &u);
    let g = lock(&l.out);
    assert_eq!(g.queue.front().expect("retained complete sweep").seq, complete);
    assert!(g.queue.back().expect("next partial picture").partial);
    assert!(g.queue.len() > 1);
}

// STOP can arrive after the poll but before the DMA read finishes. That read must not replace the held picture.
#[test]
fn roll_does_not_publish_when_hold_arrives_during_the_read() {
    struct HoldRead<'a>(&'a mut oos_hal::dho::sim::Stream, HwShared);
    impl std::io::Read for HoldRead<'_> {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            lock(&self.1).hold = true;
            std::io::Read::read(self.0, bytes)
        }
    }
    let (mut l, u) = fixture(Slow::Roll, false);
    for _ in 0..3 {
        tick(&mut l, &u);
    }
    let seq = l.n;
    let decoded = lock(&l.out).decoded;
    u.borrow_mut().pass_us(40_000);
    let (s, p) = l.config.current.clone().expect("configured");
    let mut reader = HoldRead(&mut l.c2h, l.out.clone());
    l.slow
        .step(
            Slow::Roll,
            &s,
            &p,
            super::slow::Io {
                state: &mut l.state,
                bar: &mut l.bar,
                c2h: &mut reader,
                clock: &mut l.clock,
                out: &l.out,
                n: &mut l.n,
                stamp: 0,
            },
            &|_| {},
        )
        .expect("roll read");
    assert!(lock(&l.out).hold, "hold injected during DMA");
    assert_eq!(l.n, seq);
    assert_eq!(lock(&l.out).frame.seq, seq);
    assert_eq!(lock(&l.out).decoded, decoded);
}

// Break it catches: a STOP in roll or scan read as running from the second on, because arming stays paused there
// between a STOP and the next (no batch pass ends the pause)
#[test]
fn every_stop_of_roll_and_scan_has_its_state_and_every_run_ends_it() {
    use crate::board::policy::capture::Stop;
    for mode in [Slow::Roll, Slow::Scan { delay: 0.0, single: false }] {
        let (mut l, u) = fixture(mode, false);
        for _ in 0..5 {
            tick(&mut l, &u);
        }
        for round in 0..3 {
            lock(&l.out).hold = true;
            tick(&mut l, &u);
            assert_eq!(l.stop.stop_seen(), Stop::Unarmed, "{mode:?}: STOP {round}");
            lock(&l.out).hold = false;
            tick(&mut l, &u);
            assert_eq!(l.stop.stop_seen(), Stop::Running, "{mode:?}: RUN {round}");
        }
    }
}
