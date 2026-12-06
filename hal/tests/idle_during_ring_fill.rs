// SPDX-License-Identifier: GPL-2.0-or-later

//! Stock batch ring-fill waits against the simulated FPGA and its virtual clock (ADR 0053).

use oos_hal::dho::boot::Clock;
use oos_hal::dho::bus::DmaBuf;
use oos_hal::dho::hz;
use oos_hal::dho::scu::PLAYINFO_DONE;
use oos_hal::dho::seq::{acquire_batch_on, frames, Settings, State};
use oos_hal::dho::sim::{unit, Event, Scene, Time, View};

const FIRST_TRIGGER_US: i128 = 50_000;
const WAIT_MS: u64 = 25;
const FS_PER_US: i128 = 1_000_000_000;

fn scene(p: &hz::Params, period_us: i128) -> Scene {
    Scene {
        volts: Box::new(|_, _| 0.0),
        la: None,
        first_fs: FIRST_TRIGGER_US * FS_PER_US,
        period_fs: Some(period_us * FS_PER_US),
        auto_fs: None,
        view: View { cal: [(1.0, 0.0); 4], dot_fs: p.dot_fs as i128, pre: p.pre, post: p.post },
    }
}

#[test]
fn idle_runs_while_the_ring_fills_and_never_after() {
    let s = Settings { tdiv: 1e-6, frames: 10, window: None, ..Settings::default() };
    let mut st = State::handover(1, None);
    let p = st.configure(&s, None, None).unwrap().1;
    let (u, mut bar, mut c2h, mut clock) = unit(scene(&p, 1_000));
    let mut work_clock = Time(u.clone());
    let mut dma = DmaBuf::new();
    let (mut calls, mut full_at) = (0, None);
    let r = acquire_batch_on(
        &mut st,
        &s,
        &p,
        &mut bar,
        &mut c2h,
        &mut dma,
        &mut clock,
        false,
        WAIT_MS,
        |_| {},
        || false,
        || {
            calls += 1;
            // One record arrives during each call's work.
            work_clock.sleep_us(1_000);
            if u.borrow().trigger_fs(s.frames - 1).is_some() && full_at.is_none() {
                full_at = Some(calls);
            }
            true
        },
    );
    assert_eq!(r, Ok(10));
    // One record is ready after the arm poll. Nine calls fill the ring, well before the fill budget expires.
    assert_eq!(calls, 9);
    assert_eq!(full_at, Some(calls));
    let (ready_us, readout_us) = ready_and_readout_us(&u.borrow().trace);
    assert!(readout_us - ready_us < i128::from(WAIT_MS) * 1_000);
}

#[test]
fn the_fill_budget_starts_when_the_first_record_is_ready() {
    // The trigger wait alone exceeds the fill budget. A second trigger arrives within a fresh budget, and a
    // third would arrive after it.
    check_idle_fill(16_000, 2);
}

#[test]
fn without_work_the_wait_is_unchanged() {
    // The second trigger comes after the fill deadline, leaving nine of the ten armed slots empty.
    check_idle_fill(32_000, 1);
}

fn check_idle_fill(period_us: i128, expected_count: u32) {
    let s = Settings { tdiv: 1e-6, frames: 10, window: None, ..Settings::default() };
    let mut st = State::handover(1, None);
    let p = st.configure(&s, None, None).unwrap().1;
    assert_eq!(frames(&s, &p), 10);
    let (u, mut bar, mut c2h, mut clock) = unit(scene(&p, period_us));
    let mut dma = DmaBuf::new();
    let mut calls = 0;
    let r = acquire_batch_on(
        &mut st,
        &s,
        &p,
        &mut bar,
        &mut c2h,
        &mut dma,
        &mut clock,
        false,
        WAIT_MS,
        |_| {},
        || false,
        || {
            calls += 1;
            false
        },
    );
    assert_eq!(r, Ok(expected_count));
    assert!(calls > 0, "the hook was never called");

    let (ready_us, readout_us) = ready_and_readout_us(&u.borrow().trace);
    let budget_us = i128::from(WAIT_MS) * 1_000;
    assert!(ready_us >= FIRST_TRIGGER_US && ready_us > budget_us, "first ready at {ready_us} us");
    // Readout starts within one 200 us fill poll plus the simulated register accesses.
    let fill_us = readout_us - ready_us;
    assert!((budget_us..=budget_us + 250).contains(&fill_us), "fill took {fill_us} us after first ready");
}

fn ready_and_readout_us(events: &[Event]) -> (i128, i128) {
    let mut trace = events.iter();
    let ready_us = trace
        .find_map(|event| match event {
            Event::Read { us, off: 0x4080, v, .. } if v & PLAYINFO_DONE != 0 => Some(*us),
            _ => None,
        })
        .expect("the first ready poll");
    let readout_us = trace
        .find_map(|event| match event {
            Event::Write { us, .. } => Some(*us),
            _ => None,
        })
        .expect("the first readout write after the ready poll");
    (ready_us, readout_us)
}
