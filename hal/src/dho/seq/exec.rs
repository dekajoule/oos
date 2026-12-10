// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The executor: runs the step lists that `State` builds, on the unit (`execute*`, with the AFE bus) or on any `Bus`
//! (`execute_bus*`, also the host model of the tests), and the batch loop of the live display on top of it (arm, wait
//! for the frame ring, play and read). How a step kind is carried out goes into `plain_step` (or `execute_into_until`
//! for the AFE steps); which steps a sequence has is decided in seq.rs, not here. The registers it polls and reads are
//! described in docs/protocols/. Every wait and every sleep goes through a `boot::Clock` (ADR 0053): the functions
//! ending in `_on` take one, so a host run waits in virtual time; the others are those with the system clock. The
//! sequences of the batch loop (arm, read-out, LA read, prearm, disarm) write through `bus::Grouped`: one settle after
//! each group of writes instead of the gap after every write ("Write spacing of the batch sequences" on the page of
//! the acquisition start in docs/protocols).

use super::{frame::unpad_stride, frame_stride, frames, wait_steps, Error, Settings, State, Step};
use crate::dho::afe::{self, AfeBus};
use crate::dho::boot::{Clock, SysClock};
use crate::dho::bus::{Bus, Grouped};
use crate::dho::lines::Lines;
use crate::dho::{hz, la};

/// One batch on the unit: arm `frames(s, p)` frames, wait for the first, then let the ring fill until all frames are
/// recorded or `wait_ms` have passed since the first one (0x4010 reads back the last recorded frame, so the count is
/// `0x4010 - first + 1`), then play and read exactly those frames into `dma`.
/// `armed`: `prearm` already armed this batch with the same `s` and `p`; only the wait is left.
/// Returns the count; the bytes (`count` x `frame_bytes`) are `dma.data()`.
/// Generic over the bus, so the host model (`seg::sim::Engine`) runs it too.
pub fn acquire_batch<B: crate::dho::bus::Bus, R: std::io::Read>(
    st: &mut State,
    s: &Settings,
    p: &hz::Params,
    bar: &mut B,
    c2h: &mut R,
    dma: &mut crate::dho::bus::DmaBuf,
    armed: bool,
    wait_ms: u64,
    log: impl FnMut(String),
) -> Result<u32, Error> {
    acquire_batch_until(st, s, p, bar, c2h, dma, armed, wait_ms, log, || false)
}

/// `acquire_batch` whose wait for a trigger ends with `Err(NEW_SETTINGS)` as soon as `stop()` says so (checked every
/// 10 ms): in NORMAL without a trigger the wait lasts 2 s, and new settings would wait for it.
pub fn acquire_batch_until<B: crate::dho::bus::Bus, R: std::io::Read>(
    st: &mut State,
    s: &Settings,
    p: &hz::Params,
    bar: &mut B,
    c2h: &mut R,
    dma: &mut crate::dho::bus::DmaBuf,
    armed: bool,
    wait_ms: u64,
    log: impl FnMut(String),
    stop: impl Fn() -> bool,
) -> Result<u32, Error> {
    acquire_batch_idle(st, s, p, bar, c2h, dma, armed, wait_ms, log, stop, || false)
}

/// `acquire_batch_until` that lets the caller work while the ring fills: `idle()` is called instead of the sleep
/// between two looks at the frame count, and the count is read after every call, so the read waits at most one call.
/// `idle` returns false when it has nothing to do (the wait then sleeps as without it).
pub fn acquire_batch_idle<B: crate::dho::bus::Bus, R: std::io::Read>(
    st: &mut State,
    s: &Settings,
    p: &hz::Params,
    bar: &mut B,
    c2h: &mut R,
    dma: &mut crate::dho::bus::DmaBuf,
    armed: bool,
    wait_ms: u64,
    log: impl FnMut(String),
    stop: impl Fn() -> bool,
    idle: impl FnMut() -> bool,
) -> Result<u32, Error> {
    let mut clock = SysClock::default();
    acquire_batch_on(st, s, p, bar, c2h, dma, &mut clock, armed, wait_ms, log, stop, idle)
}

/// `acquire_batch_idle` on `clock`: the wait for the first frame, the wait while the ring fills and their sleeps.
pub fn acquire_batch_on<B: crate::dho::bus::Bus, R: std::io::Read, C: Clock>(
    st: &mut State,
    s: &Settings,
    p: &hz::Params,
    bar: &mut B,
    c2h: &mut R,
    dma: &mut crate::dho::bus::DmaBuf,
    clock: &mut C,
    armed: bool,
    wait_ms: u64,
    log: impl FnMut(String),
    stop: impl Fn() -> bool,
    idle: impl FnMut() -> bool,
) -> Result<u32, Error> {
    let fill = |_| Fill { wait_us: wait_ms * 1000, hold: false, frame_ns: 0, least_us: 0, full_us: 0 };
    let mut idle = idle;
    acquire_batch_planned(st, s, p, bar, c2h, dma, clock, armed, fill, log, stop, |_, _| idle())
}

/// The wait for further frames after the first one of a batch (`acquire_batch_planned`): `wait_us` from the first,
/// less `frame_ns` for each frame in the ring but not below `least_us` (`end_us`), and with `hold` the whole of it,
/// also once the ring holds every frame armed, so that the read starts at a planned time (a slot) and not when the
/// ring is full. `frame_ns` is the read of one frame: where the read takes as long as the frames it reads (the FPGA
/// plays every sample of a compressed record), a ring that holds more ends its fill sooner, and the read still ends
/// `wait_us` after the first frame. `full_us` (0: none) goes on past that end while the ring holds fewer frames than
/// armed, until it holds all of them or `full_us` after the first frame: a batch of a fixed count keeps its count when
/// its first frame came late, and its read moves instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fill {
    pub wait_us: u64,
    pub hold: bool,
    pub frame_ns: u64,
    pub least_us: u64,
    pub full_us: u64,
}

impl Fill {
    /// The time between two looks at the ring in a fill that has no idle work (`acquire_batch_planned`): past its end
    /// (`full_us`), the time a fill went on is some this many a look.
    pub const LOOK_US: u64 = 200;

    /// The time between two looks at the stop request in a fill (`acquire_batch_planned`), as in the wait for the
    /// first trigger (every 20 polls of 500 us).
    pub const STOP_LOOK_US: u64 = 10_000;

    /// How long after the first frame the fill ends while the ring holds `count` frames.
    pub fn end_us(&self, count: u32) -> u64 {
        let read_us = (count as u64).saturating_mul(self.frame_ns) / 1000;
        self.wait_us.saturating_sub(read_us).max(self.least_us)
    }

    /// What the first frame's detection and the looks at the ring may be late by, against the time of the frames
    /// after it (`can_come`): the coarse poll of the first trigger (500 us) and a look (200 us), with room to spare.
    pub const LATE_US: u64 = 1_000;

    /// Whether the fill goes on `elapsed_us` after the first frame with `count` of `armed` frames in the ring.
    pub fn goes_on(&self, elapsed_us: u64, count: u32, armed: u32) -> bool {
        let short = count < armed;
        (short || self.hold) && elapsed_us < self.end_us(count) || short && elapsed_us < self.full_us
    }

    /// Whether a frame after the `count` in the ring can complete before the fill ends. The frames of a batch are
    /// assumed to be at least one record (`record_us`) apart, as the FPGA fills the pre-trigger samples of each again
    /// whatever the trigger rate (assumed from the rates of this tree and the fork's release v0.2.2, not measured
    /// alone; docs/protocols/acquisition-start.md). The frame after the first `count` is then due `count` records after
    /// the first one was complete. That was `ahead_us` before the fill's start: 0 where the first frame was waited
    /// for, else how long ago the earliest it could be complete (a record after the arm) lies, for a first frame found
    /// there at once (a batch armed ahead and read late, whose frames came meanwhile). The fill's
    /// end is the later of `end_us` and `full_us`, as in `goes_on`. A fill without this waits out `wait_us` for a frame
    /// that cannot come: at 1 ms/div, 100 kpts (a record of 16 ms) the second frame is there 16 ms after the first and
    /// the 25 ms wait went on for a third due at 32 ms, as dead time of every batch (some 4.5 ms of 21.7 a record). A
    /// held fill is not asked: it reads at the planned time whatever the ring holds. A frame due within `LATE_US` of
    /// the fill's end is still waited for.
    pub fn can_come(&self, count: u32, record_us: u64, ahead_us: u64) -> bool {
        let end = self.end_us(count).max(self.full_us);
        let due_us = (count as u64).saturating_mul(record_us).saturating_sub(ahead_us);
        self.hold || due_us <= end.saturating_add(Self::LATE_US)
    }
}

/// `acquire_batch_on` whose fill is planned when the first frame is there: `fill` is called once, with `clock`'s time
/// then (us), after the wait for the first trigger and before the wait for more frames. A caller whose read is due at
/// a time of its own plans the fill from that time, whatever the first trigger took. `idle` is called at each look at
/// the ring with the time left of the fill then (us, `Fill::end_us` of the frames in it) and the frames in it: work it
/// does that takes longer moves the read. `stop()` is looked at every `Fill::STOP_LOOK_US` of the fill as well: a yes
/// ends the fill there and the frames in the ring are read (the wait for the first trigger ends with
/// `Err(NEW_SETTINGS)` instead).
pub fn acquire_batch_planned<B: crate::dho::bus::Bus, R: std::io::Read, C: Clock>(
    st: &mut State,
    s: &Settings,
    p: &hz::Params,
    bar: &mut B,
    c2h: &mut R,
    dma: &mut crate::dho::bus::DmaBuf,
    clock: &mut C,
    armed: bool,
    fill: impl FnOnce(u64) -> Fill,
    mut log: impl FnMut(String),
    stop: impl Fn() -> bool,
    mut idle: impl FnMut(u64, u32) -> bool,
) -> Result<u32, Error> {
    let bar = &mut Grouped(bar);
    let nf = frames(s, p);
    let (arm, armed_at) = if armed { (wait_steps(p), st.armed_at_us.take()) } else { (st.arm_steps(s, p), None) };
    // when the arm was done, and whether the wait for the first record was one (`can_come`)
    let (mut arm_done_us, mut waited) = (armed_at, true);
    for step in &arm {
        if is_first_trigger(step) {
            // the earliest the first record can be complete: its samples after the trigger, counted from the arm
            let armed_at = armed_at.unwrap_or_else(|| clock.now_us());
            arm_done_us = Some(armed_at);
            let estimate = armed_at + p.memsel.saturating_sub(p.pre) as u64 * 1_000_000 / p.rate.max(1);
            let polled_us = clock.now_us();
            poll_step(step, bar, clock, &mut log, &stop, Some(estimate))?;
            waited = clock.now_us() - polled_us >= Fill::LATE_US;
        } else {
            plain_step(step, bar, c2h, dma, clock, &mut log, &stop)?;
        }
    }
    let t = clock.now_us();
    let fill = fill(t);
    let mut count = bar.rd(0x4010).wrapping_add(1).min(nf);
    let mut look = t + Fill::STOP_LOOK_US;
    // two frames are at least a record apart (assumed, `can_come`): no wait for one that cannot come in the fill
    let record_us = p.memsel as u64 * 1_000_000 / p.rate.max(1);
    // a first record found at once was complete some time before (a batch armed ahead and read late): no sooner than a
    // record after the arm, and the frames after it follow from that time
    let ahead_us = if waited { 0 } else { t.saturating_sub(arm_done_us.unwrap_or(t) + record_us) };
    while fill.goes_on(clock.now_us() - t, count, nf) && fill.can_come(count, record_us, ahead_us) {
        // a stop request ends the fill, not the batch: the frames in the ring are read, the first one is complete
        // (as the fork's fill does, its `fill_count`), and a held fill no longer runs out its step
        let now = clock.now_us();
        if now >= look {
            if stop() {
                log(format!("fill cut by a stop request after {:.1} ms", (now - t) as f64 * 1e-3));
                break;
            }
            look = now + Fill::STOP_LOOK_US;
        }
        if !idle(fill.end_us(count).saturating_sub(clock.now_us() - t), count) {
            clock.sleep_us(Fill::LOOK_US);
        }
        count = bar.rd(0x4010).wrapping_add(1).clamp(1, nf);
    }
    log(format!("{} of {} frames after {:.1} ms", count, nf, (clock.now_us() - t) as f64 * 1e-3));
    execute_bus_on(&st.read_steps(s, p, count), bar, c2h, dma, clock, &mut log, &|| false)?;
    Ok(count)
}

/// A second read of frame `index` of the batch just read with FPGA compression (`s.compress` > 1), this time raw: the
/// same record, every sample (fork, docs/fork/compress.md). The ring is played again as for the LA read and the stamp
/// plays of hardware segments; nothing may arm or write the FPGA in between. The frame lands in `dma`
/// (`frame_bytes` of `raw_settings(s)`): the whole record, also after a cropped compressed play.
pub fn read_raw_again<B: crate::dho::bus::Bus, R: std::io::Read>(
    st: &mut State,
    s: &Settings,
    p: &hz::Params,
    bar: &mut B,
    c2h: &mut R,
    dma: &mut crate::dho::bus::DmaBuf,
    index: u32,
    log: impl FnMut(String),
) -> Result<(), Error> {
    execute_bus(&st.read_steps_at(&raw_settings(s), p, index, 1), &mut Grouped(bar), c2h, dma, log)
}

/// `s` without the FPGA compression: what `read_raw_again` reads with. The window of a compressed play (a crop,
/// `crop_ok`) is dropped: the raw read is for the measurements, which take the whole record.
pub fn raw_settings(s: &Settings) -> Settings {
    let window = if s.compress > 1 && s.play4 { None } else { s.window };
    Settings { compress: 1, frames: 1, window, ..s.clone() }
}

/// Arms the next batch right after a read (and the LA read of the same record), so the FPGA records while the host
/// decodes: the same writes as the arm `acquire_batch` would issue next, earlier. Read it with `acquire_batch(..,
/// armed = true, ..)` and the same `s` and `p`; anything else that writes the FPGA first needs `disarm`. The steps'
/// polls and sleeps run on `clock`, the caller's (the loop's).
pub fn prearm<B: Bus, R: std::io::Read, C: Clock>(
    st: &mut State,
    s: &Settings,
    p: &hz::Params,
    bar: &mut B,
    c2h: &mut R,
    clock: &mut C,
    mut log: impl FnMut(String),
) -> Result<(), Error> {
    let mut dma = crate::dho::bus::DmaBuf::new();
    st.armed_at_us = None;
    execute_bus_on(&st.arm_only_steps(s, p), &mut Grouped(bar), c2h, &mut dma, clock, &mut log, &|| false)?;
    st.armed_at_us = Some(clock.now_us());
    Ok(())
}

/// Stops an acquisition armed by `prearm` that will not be read (`State::disarm_steps`), its poll on `clock`.
pub fn disarm<B: Bus, R: std::io::Read, C: Clock>(
    st: &mut State,
    bar: &mut B,
    c2h: &mut R,
    clock: &mut C,
    mut log: impl FnMut(String),
) -> Result<(), Error> {
    let bar = &mut Grouped(bar);
    st.armed_at_us = None;
    execute_bus_on(&st.disarm_steps(), bar, c2h, &mut crate::dho::bus::DmaBuf::new(), clock, &mut log, &|| false)?;
    let start = clock.now_us();
    loop {
        if bar.rd(0x4034) & crate::dho::scu::status::STOPPED != 0 {
            return Ok(());
        }
        if clock.now_us() - start >= 30_000 {
            return Err("disarm unconfirmed: STOPPED not set after stop".into());
        }
        clock.sleep_us(500);
    }
}

/// The LA read of the acquisition just read out (`la_read_steps`) on the unit: LA words, bit n = Dn, word `start` of
/// `la::window` first.
pub fn acquire_la<B: Bus, R: std::io::Read>(
    st: &mut State,
    s: &Settings,
    p: &hz::Params,
    bar: &mut B,
    c2h: &mut R,
    log: impl FnMut(String),
) -> Result<Vec<u16>, Error> {
    let (n, _) = la::window(&la::timing(p, s.mask));
    let steps = st.la_read_steps(s, p);
    let bar = &mut Grouped(bar);
    let mut dma = crate::dho::bus::DmaBuf::new();
    match execute_bus(&steps, bar, c2h, &mut dma, log) {
        Ok(()) => Ok(la::words(dma.data(), n as usize)),
        Err(e) => {
            // the read failed before `la::restore` ran: without it the stream stays on the LA and the analog is gone
            for (off, v) in la::restore(&mut st.sh) {
                bar.wr(off, v);
            }
            Err(e)
        }
    }
}

/// Runs steps that need only the register window and the C2H stream (no AFE step) on any `Bus`: the unit, or a model
/// of it in the tests. The Read step goes into `dma` like `execute_into_until`.
pub fn execute_bus<B: crate::dho::bus::Bus, R: std::io::Read>(
    steps: &[Step],
    bar: &mut B,
    c2h: &mut R,
    dma: &mut crate::dho::bus::DmaBuf,
    mut log: impl FnMut(String),
) -> Result<(), Error> {
    execute_bus_until(steps, bar, c2h, dma, &mut log, &|| false)
}

/// `execute_bus` whose polls end early with `Err(NEW_SETTINGS)` when `stop()` says so (checked every 10 ms).
pub fn execute_bus_until<B: crate::dho::bus::Bus, R: std::io::Read>(
    steps: &[Step],
    bar: &mut B,
    c2h: &mut R,
    dma: &mut crate::dho::bus::DmaBuf,
    log: &mut impl FnMut(String),
    stop: &impl Fn() -> bool,
) -> Result<(), Error> {
    execute_bus_on(steps, bar, c2h, dma, &mut SysClock::default(), log, stop)
}

/// `execute_bus_until` on `clock`: the polls and the sleeps of the steps.
pub fn execute_bus_on<B: crate::dho::bus::Bus, R: std::io::Read, C: Clock>(
    steps: &[Step],
    bar: &mut B,
    c2h: &mut R,
    dma: &mut crate::dho::bus::DmaBuf,
    clock: &mut C,
    log: &mut impl FnMut(String),
    stop: &impl Fn() -> bool,
) -> Result<(), Error> {
    for s in steps {
        plain_step(s, bar, c2h, dma, clock, log, stop)?;
    }
    Ok(())
}

/// One step of `execute_bus` / `execute_into_until` other than the AFE steps.
fn plain_step<B: crate::dho::bus::Bus, R: std::io::Read, C: Clock>(
    s: &Step,
    bar: &mut B,
    c2h: &mut R,
    dma: &mut crate::dho::bus::DmaBuf,
    clock: &mut C,
    log: &mut impl FnMut(String),
    stop: &impl Fn() -> bool,
) -> Result<(), Error> {
    match s {
        Step::Wr((off, v)) => bar.wr(*off, *v),
        Step::Afe(_) => return Err("AFE step without AFE bus".into()),
        Step::Poll { .. } => poll_step(s, bar, clock, log, stop, None)?,
        Step::Read { frames, frame } => read_play((*frames, *frame, frame_stride(*frame)), bar, c2h, dma, log)?,
        Step::ReadPadded { frames, frame, stride } => read_play((*frames, *frame, *stride), bar, c2h, dma, log)?,
        Step::Peek(regs) => {
            log(regs.iter().map(|r| format!("{:#06x} = {:#010x}", r, bar.rd(*r))).collect::<Vec<_>>().join(", "))
        }
        Step::Sleep { us } => clock.sleep_us(*us as u64),
        Step::Note(n) => log(n.clone()),
    }
    Ok(())
}

/// The poll of the first record of a batch (`wait_steps`): it alone gets an estimate in `poll_step`.
fn is_first_trigger(s: &Step) -> bool {
    matches!(s, Step::Poll { reg: 0x4080, bit, .. } if *bit == crate::dho::scu::PLAYINFO_DONE)
}

/// Poll steps: 500 us apart until `ms`, a stop request checked every 20 polls. With `first`, the estimated earliest
/// completion of the first record (`Clock::now_us`), the poll sleeps until it (at most `FIRST_SLEEP_US`), polls every
/// `FIRST_STEP_US` for `FIRST_WINDOW_US` after it, then goes on 500 us after the estimate: a record that completes just
/// after a poll no longer costs most of the 500 us (fork release v0.2.2). An estimate less than `FIRST_WINDOW_US` old
/// still gets the rest of its window (the record may complete any moment); an older one changes nothing. The writes
/// and their order stay the same; at most five reads are added.
fn poll_step<B: crate::dho::bus::Bus, C: Clock>(
    s: &Step,
    bar: &mut B,
    clock: &mut C,
    log: &mut impl FnMut(String),
    stop: &impl Fn() -> bool,
    first: Option<u64>,
) -> Result<(), Error> {
    let Step::Poll { reg, bit, ms, what } = s else { return Ok(()) };
    let t = clock.now_us();
    let ms_since = |clock: &mut C| (clock.now_us() - t) as f64 * 1e-3;
    let mut last = bar.rd(*reg);
    let mut delay = POLL_US;
    if let Some(estimate) = first.filter(|e| last & bit == 0 && t < e + FIRST_WINDOW_US) {
        let limit = t + FIRST_SLEEP_US;
        let from = estimate.clamp(t, limit);
        let end = (estimate + FIRST_WINDOW_US).min(limit);
        // no stop check in here: the fine phase ends within `FIRST_SLEEP_US`, the time of the 20 coarse polls between
        // two checks, and the first check comes as before after 20 coarse polls
        loop {
            let now = clock.now_us();
            if last & bit != 0 || now >= end {
                break;
            }
            clock.sleep_us(if now < from { from - now } else { FIRST_STEP_US.min(end - now) });
            last = bar.rd(*reg);
        }
        // the coarse polls go on where the first one would have been, after the fine ones
        delay = (from + POLL_US).saturating_sub(clock.now_us());
    }
    let mut k = 0u32;
    while last & bit == 0 && clock.now_us() - t < *ms * 1000 {
        if delay > 0 {
            clock.sleep_us(delay);
        }
        delay = POLL_US;
        last = bar.rd(*reg);
        k += 1;
        if k.is_multiple_of(20) && last & bit == 0 && stop() {
            log(format!("{} {} ({:.1} ms)", what, NEW_SETTINGS, ms_since(clock)));
            return Err(NEW_SETTINGS.into());
        }
    }
    let ok = last & bit != 0;
    log(format!(
        "{} {} ({:#x} = {:#010x}, {:.1} ms)",
        what,
        if ok { "ok" } else { "TIMEOUT" },
        reg,
        last,
        ms_since(clock)
    ));
    if !ok && *reg == 0x4080 {
        // 0x4030 bit 20 = mask/zone read-back started, [3:0] = FSM state (5 = waiting for the column window)
        let st = bar.rd(0x4030);
        return Err(format!(
            "no acquisition (0x4080 bit30 not set; 0x4030 = {:#010x}, readback {}, state {})",
            st,
            st >> 20 & 1,
            st & 0xf
        )
        .into());
    }
    Ok(())
}

const POLL_US: u64 = 500;
const FIRST_STEP_US: u64 = 50;
const FIRST_WINDOW_US: u64 = 200;
const FIRST_SLEEP_US: u64 = 10_000;

/// The read of a play: `frames` frames of `frame` bytes, `stride` bytes apart in the stream, into `dma` without the
/// bytes between them.
fn read_play<B: crate::dho::bus::Bus, R: std::io::Read>(
    (frames, frame, stride): (usize, usize, usize),
    bar: &mut B,
    c2h: &mut R,
    dma: &mut crate::dho::bus::DmaBuf,
    log: &mut impl FnMut(String),
) -> Result<(), Error> {
    // the play starts with the last write: a group's settle before its stream is read
    bar.settle();
    let bytes = frames * stride;
    let detail = |e: &std::io::Error, bar: &mut B| match e.kind() {
        // the FPGA did not deliver the play within xdma.ko's c2h_timeout: the caller recovers
        std::io::ErrorKind::TimedOut => format!(
            "{}: {} bytes asked (0x4034 = {:#x}, 0x4080 = {:#x}, 0x4010 = {:#x})",
            DMA_TIMEOUT,
            bytes,
            bar.rd(0x4034),
            bar.rd(0x4080),
            bar.rd(0x4010)
        ),
        _ => format!("c2h read of {} bytes: {} (0x4034 = {:#x})", bytes, e, bar.rd(0x4034)),
    };
    let buf = dma
        .read(c2h, bytes, |got, k| log(format!("c2h: short read of {} bytes (at {} of {})", k, got, bytes)))
        .map_err(|e| Error::Dma { kind: e.kind(), detail: detail(&e, bar) })?;
    let n = unpad_stride(buf, frame, stride);
    dma.truncate(n);
    Ok(())
}

/// Runs steps on the unit; returns the bytes of the Read step. `log` gets notes and poll results.
#[cfg(target_os = "linux")]
pub fn execute(
    steps: &[Step],
    bar: &mut crate::dho::bus::Bar1,
    afe_bus: Option<&mut afe::GpioAfe>,
    c2h: &mut std::fs::File,
    log: impl FnMut(String),
) -> Result<Vec<u8>, Error> {
    let mut dma = crate::dho::bus::DmaBuf::new();
    execute_into_until(steps, bar, afe_bus, c2h, &mut dma, log, || false)?;
    Ok(dma.into_vec())
}

/// What `execute_until` returns when `stop` ended a poll: the same state of the FPGA as a poll that timed out.
pub const NEW_SETTINGS: &str = "stopped for new settings";

/// The start of the error of a C2H read that timed out (ETIMEDOUT from xdma.ko after its `c2h_timeout`): the FPGA did
/// not deliver the play. The bytes of the read are dropped (`DmaBuf::read` leaves none); the next arm starts with the
/// stop sequence.
pub const DMA_TIMEOUT: &str = "c2h DMA timeout";

/// `execute` whose polls end early with `Err(NEW_SETTINGS)` when `stop()` says so (checked every 10 ms).
#[cfg(target_os = "linux")]
pub fn execute_until(
    steps: &[Step],
    bar: &mut crate::dho::bus::Bar1,
    afe_bus: Option<&mut afe::GpioAfe>,
    c2h: &mut std::fs::File,
    log: impl FnMut(String),
    stop: impl Fn() -> bool,
) -> Result<Vec<u8>, Error> {
    let mut dma = crate::dho::bus::DmaBuf::new();
    execute_into_until(steps, bar, afe_bus, c2h, &mut dma, log, stop)?;
    Ok(dma.into_vec())
}

/// `execute` with the Read step into `dma` (kept across batches): the bytes are `dma.data()`, without padding. Polls
/// end early like `execute_until`.
#[cfg(target_os = "linux")]
pub fn execute_into_until(
    steps: &[Step],
    bar: &mut crate::dho::bus::Bar1,
    afe_bus: Option<&mut afe::GpioAfe>,
    c2h: &mut std::fs::File,
    dma: &mut crate::dho::bus::DmaBuf,
    log: impl FnMut(String),
    stop: impl Fn() -> bool,
) -> Result<(), Error> {
    let mut lines = crate::dho::lines::UnitLines;
    execute_on(steps, bar, afe_bus, c2h, &mut lines, dma, &mut SysClock::default(), log, stop)
}

/// `execute_into_until` on any unit: the register window, the front-end bus (None: an AFE step is an error), the
/// stream, the single lines and the clock are given. The unit's are `Bar1`, `GpioAfe`, the C2H file, `UnitLines` and
/// `SysClock`; a host run gives the simulated unit's (ADR 0053).
pub fn execute_on<B: Bus, A: AfeBus, R: std::io::Read, L: Lines, C: Clock>(
    steps: &[Step],
    bar: &mut B,
    mut afe_bus: Option<&mut A>,
    c2h: &mut R,
    lines: &mut L,
    dma: &mut crate::dho::bus::DmaBuf,
    clock: &mut C,
    mut log: impl FnMut(String),
    stop: impl Fn() -> bool,
) -> Result<(), Error> {
    for s in steps {
        match s {
            Step::Afe(afe::Op::Afe { ch, reg, val }) => {
                afe_bus.as_deref_mut().ok_or("AFE step without AFE bus")?.write(*ch, *reg, *val)
            }
            Step::Afe(afe::Op::Gear { ch, gear }) => lines.gear(*ch, *gear).map_err(|e| format!("gear: {}", e))?,
            Step::Afe(afe::Op::Adc(w)) => {
                clock.sleep_us(100);
                bar.wr(0x1034, *w);
                clock.sleep_us(100);
            }
            _ => plain_step(s, bar, c2h, dma, clock, &mut log, &stop)?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod first_trigger_tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    /// A clock and a status register that share one time: 0x4080 shows PLAYINFO_DONE from `done_at` on.
    struct T(Rc<Cell<u64>>);
    impl Clock for T {
        fn sleep_us(&mut self, us: u64) {
            self.0.set(self.0.get() + us);
        }
        fn now_us(&mut self) -> u64 {
            self.0.get()
        }
    }
    struct B(Rc<Cell<u64>>, u64, u32);
    impl Bus for B {
        fn wr(&mut self, _: u32, _: u32) {}
        fn rd(&mut self, off: u32) -> u32 {
            if off == 0x4080 {
                self.2 += 1;
            }
            if off == 0x4080 && self.0.get() >= self.1 {
                crate::dho::scu::PLAYINFO_DONE
            } else {
                0
            }
        }
    }
    const POLL: Step = Step::Poll { reg: 0x4080, bit: crate::dho::scu::PLAYINFO_DONE, ms: 20, what: "test" };

    fn run(done_at: u64, first: Option<u64>, stop: impl Fn() -> bool) -> (Result<(), Error>, u64, u32) {
        let t = Rc::new(Cell::new(1000));
        let mut bar = B(t.clone(), 1000 + done_at, 0);
        let r = poll_step(&POLL, &mut bar, &mut T(t.clone()), &mut |_| {}, &stop, first.map(|f| 1000 + f));
        (r, t.get() - 1000, bar.2)
    }

    #[test]
    fn the_first_record_is_seen_within_fifty_us_of_its_completion() {
        assert!(is_first_trigger(&POLL));
        let (r, at, _) = run(330, Some(300), || false);
        assert!(r.is_ok());
        assert_eq!(at, 350);
        // without the estimate the 500 us grid sees it only at 500
        assert_eq!(run(330, None, || false).1, 500);
    }

    #[test]
    fn after_the_window_the_polls_keep_the_500_us_grid_from_the_estimate() {
        // estimate at 300: fine polls at 300..500, then coarse at 800, 1300, ...
        let (r, at, reads) = run(1200, Some(300), || false);
        assert!(r.is_ok());
        assert_eq!(at, 1300);
        // 1 at the start, 5 fine (300, 350, ..., 500), 2 coarse (800, 1300)
        assert_eq!(reads, 8);
        // without: 1 + 3 coarse (500, 1000, 1500)
        assert_eq!(run(1200, None, || false), (Ok(()), 1500, 4));
    }

    #[test]
    fn an_estimate_just_past_gets_the_rest_of_its_window() {
        // poll starts at 1000, estimate 100 us before: fine reads at 1050, 1100 (the window ends at 1100), then the
        // coarse grid as without the estimate, from the start of the poll (1500)
        let t = Rc::new(Cell::new(1000));
        let mut bar = B(t.clone(), 1300, 0);
        assert!(poll_step(&POLL, &mut bar, &mut T(t.clone()), &mut |_| {}, &|| false, Some(900)).is_ok());
        assert_eq!((t.get(), bar.2), (1500, 4));
    }

    #[test]
    fn an_estimate_in_the_past_or_a_done_record_changes_nothing() {
        let t = Rc::new(Cell::new(5000));
        let mut bar = B(t.clone(), 5700, 0);
        assert!(poll_step(&POLL, &mut bar, &mut T(t.clone()), &mut |_| {}, &|| false, Some(1000)).is_ok());
        assert_eq!(t.get(), 6000);
        assert_eq!(run(0, Some(300), || false), (Ok(()), 0, 1));
    }

    #[test]
    fn a_far_estimate_sleeps_at_most_ten_ms_and_stops_keep_their_cadence() {
        let (r, at, reads) = run(u64::MAX / 2, Some(1_000_000), || false);
        assert!(r.is_err(), "no record: the timeout of the step");
        assert_eq!(at, 20_000);
        // 1 at the start, 1 after the 10 ms sleep, then every 500 us from 10.5 ms to 20 ms
        assert_eq!(reads, 2 + 20);
        // a stop request is seen at the 20th coarse poll, as without the estimate
        let (r, at, _) = run(u64::MAX / 2, Some(1_000_000), || true);
        assert_eq!(r.map_err(|e| e.to_string()), Err(NEW_SETTINGS.to_string()));
        assert_eq!(at, FIRST_SLEEP_US + 20 * POLL_US);
        assert_eq!(run(u64::MAX / 2, None, || true).1, 20 * POLL_US);
    }
}
