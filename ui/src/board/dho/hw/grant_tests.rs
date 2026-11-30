// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Grant changes through the real acquisition loop and the simulated unit (ADR 0053). No worker threads or wall clock.

use super::{liverun::SimPort, plan, port::Hw, settings, Loop};
use crate::board::{lock, pipe, HwShared, Shared};
use crate::model::{tscales, Model};
use oos_hal::dho::sim::{unit, Event, Scene, Unit, View};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Grants {
    grant: AtomicU32,
    after_read: AtomicU32,
    caps: Mutex<Vec<u32>>,
    back: Mutex<Vec<Box<dyn std::any::Any + Send>>>,
}

impl pipe::Workers for Grants {
    fn accepting(&self) -> bool {
        true
    }
    fn grant(&self, cap: u32) -> u32 {
        self.caps.lock().unwrap().push(cap);
        self.grant.load(Relaxed).min(cap)
    }
    fn take_buffer(&self) -> Option<Box<dyn std::any::Any + Send>> {
        self.back.lock().unwrap().pop()
    }
    fn feed(&self, feed: pipe::Feed) {
        self.back.lock().unwrap().push(feed.raw.into_any());
    }
    fn help(&self, _: &mut pipe::Helper) -> bool {
        false
    }
    fn help_done(&self, _: &mut pipe::Helper) {
        let next = self.after_read.swap(0, Relaxed);
        if next > 0 {
            self.grant.store(next, Relaxed);
        }
    }
}

struct Run {
    l: Loop<SimPort>,
    u: Rc<RefCell<Unit>>,
    workers: &'static Grants,
    _stand_in: pipe::StandIn,
}

impl Run {
    fn new(grant: u32) -> Self {
        let mut m = Model { tscale: tscales().iter().position(|&t| t == 5e-9).unwrap(), ..Default::default() };
        for (c, ch) in m.ch.iter_mut().enumerate() {
            ch.on = c == 0;
        }
        let want = settings(&m, false);
        let p = oos_hal::dho::hz::prep(want.mask, oos_hal::dho::seq::tdiv_fs(want.tdiv), want.depth, 0);
        let scene = Scene {
            volts: Box::new(|_, _| 0.0),
            la: None,
            first_fs: 1_000_000_000,
            period_fs: Some(1_000_000_000),
            auto_fs: None,
            view: View {
                cal: std::array::from_fn(|c| (want.ch[c].scale, want.ch[c].offset)),
                dot_fs: p.dot_fs as i128,
                pre: p.pre,
                post: p.post,
            },
        };
        let (u, bar, c2h, clock) = unit(scene);
        let hw = Hw { bar, c2h, clock, afe: None, lines: Default::default(), port: SimPort(None) };
        let out: HwShared = Arc::new(Mutex::new(Shared { want: Some(want.clone()), ..Default::default() }));
        let workers = Box::leak(Box::new(Grants::default()));
        workers.grant.store(grant, Relaxed);
        let stand_in = pipe::stand_in(workers);
        plan::force_prearm(Some(true));
        let mut l = Loop::new(hw, want.mask, false, "/nonexistent".into(), out);
        // Invented calibration permits a later ADC-mode change without files from a unit.
        let adc =
            oos_hal::dho::madeup::payloads([0; 4]).into_iter().find(|(name, _)| *name == "cal_adc.hex").unwrap().1;
        l.cal_adc = Some(oos_hal::dho::adc::CalAdc::from_payload(adc).unwrap());
        Self { l, u, workers, _stand_in: stand_in }
    }

    fn pass(&mut self, current: u32, next: u32) {
        self.u.borrow_mut().trace.clear();
        self.l.pass();
        let (b, _, count, _, _) = self.l.batch.fresh.as_ref().expect("batch read");
        assert_eq!((b.frames, *count), (current, current), "read the batch that was armed");
        assert_eq!(self.l.armed.as_ref().map(|a| a.0.frames), Some(next), "successor plan");
        let u = self.u.borrow();
        let played = u
            .trace
            .iter()
            .filter_map(|e| match e {
                Event::Played { first, last, .. } => Some(last - first + 1),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(played, vec![current], "hardware read-out count");
        let last = u.trace.iter().rev().find_map(|e| match e {
            Event::Write { off: 0x4018, v, .. } => Some(*v),
            _ => None,
        });
        assert_eq!(last, Some(next - 1), "successor count reaches the hardware");
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        plan::force_prearm(None);
    }
}

#[test]
fn prearm_grants_grow_and_shrink_without_changing_the_armed_batch() {
    let mut r = Run::new(5);
    r.pass(5, 5);
    let cap = r.workers.caps.lock().unwrap()[0];
    for (grant, current, next) in [(190, 5, 190), (15, 190, 15), (198, 15, 198), (1, 198, 5), (u32::MAX, 5, cap)] {
        r.workers.grant.store(grant, Relaxed);
        r.pass(current, next);
    }
    assert!(r.workers.caps.lock().unwrap().iter().all(|&c| c == cap), "grant always sees the uncapped plan");
    assert_eq!(r.l.config.configs, 1, "grant changes do not reconfigure the unit");
}

#[test]
fn prearm_refreshes_the_grant_after_readout() {
    let mut r = Run::new(5);
    r.workers.after_read.store(190, Relaxed);
    r.pass(5, 190);
    r.workers.after_read.store(15, Relaxed);
    r.pass(190, 15);
}

#[test]
fn run_after_stop_uses_the_current_grant() {
    let mut r = Run::new(5);
    r.pass(5, 5);
    lock(&r.l.out).hold = true;
    r.l.pass();
    assert!(!r.l.armed.is_some(), "STOP disarms the successor");
    r.workers.grant.store(190, Relaxed);
    lock(&r.l.out).hold = false;
    r.pass(190, 190);
}

#[test]
fn settings_changes_replace_the_armed_batch_and_its_grant_cap() {
    let mut r = Run::new(190);
    r.pass(190, 190);
    {
        let mut g = lock(&r.l.out);
        let s = g.want.as_mut().unwrap();
        s.tdiv = 1e-6;
        s.mask = 0xb;
    }
    r.workers.grant.store(15, Relaxed);
    r.pass(15, 15);
    assert_eq!(r.l.config.configs, 2);
    assert_eq!(r.l.armed.as_ref().unwrap().0.mask, 0xb);
    let caps = r.workers.caps.lock().unwrap();
    assert!(caps.last().unwrap() < &caps[0], "new settings supply the new uncapped plan");
}
