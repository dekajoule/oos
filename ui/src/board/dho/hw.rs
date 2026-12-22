// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Hardware source: acquisitions through `oos_hal::dho::seq` (configure on change, arm, wait, read the whole record),
//! decoded into volts per channel. The UI aligns each frame with the software trigger engine (all 12 trigger types on
//! real data; the hardware itself triggers with an edge on the source at the level, in AUTO or NORMAL).

#[cfg(any(target_os = "linux", test))]
mod afg;
#[cfg(any(target_os = "linux", test))]
mod batch;
#[cfg(any(target_os = "linux", test))]
mod cadence_log;
#[cfg(test)]
mod cadence_tests;
#[cfg(test)]
mod cal_tests;
#[cfg(test)]
mod compress_tests;
#[cfg(any(target_os = "linux", test))]
mod config;
#[cfg(test)]
mod crop_tests;
mod decode;
#[cfg(any(target_os = "linux", test))]
mod dmafault;
#[cfg(test)]
mod frame0_tests;
#[cfg(test)]
mod grant_tests;
#[cfg(test)]
mod liverun;
mod plan;
mod port;
#[cfg(test)]
mod recovery_tests;
#[cfg(test)]
mod roll_tests;
mod seg;
mod serial;
mod settings;
#[cfg(any(target_os = "linux", test))]
mod slow;
#[cfg(any(target_os = "linux", test))]
mod stop;
#[cfg(test)]
mod stop_tests;
#[cfg(test)]
mod tests;
mod trim;
mod units;

#[cfg(any(target_os = "linux", test))]
use self::afg::AfgRun;
#[cfg(any(target_os = "linux", test))]
use self::batch::{BatchRun, Fresh};
#[cfg(any(target_os = "linux", test))]
use self::config::{ConfigRun, Request};
#[cfg(test)]
pub use self::decode::{codes_into, decode, decode_into};
#[cfg(any(target_os = "linux", test))]
use self::plan::{batch_plan, disarm};
#[cfg(any(target_os = "linux", test))]
use self::seg::{seg_abort, seg_step, SegRun};
pub use self::serial::serial_debug;
#[cfg(test)]
pub use self::settings::roll_la_t0;
#[cfg(any(target_os = "linux", test))]
use self::settings::single_wants_more;
pub use self::settings::{avg_hw_ok, seg_max, settings, slow_mode, ROLL_TDIV};
#[cfg(any(target_os = "linux", test))]
use self::slow::SlowRun;
#[cfg(any(target_os = "linux", test))]
use self::stop::StopRun;
#[cfg(any(target_os = "linux", test))]
use self::trim::TrimRun;
#[cfg(any(target_os = "linux", test))]
use self::units::{counter_tick, unit_key, UnitGuard, UnitJobs};
pub use self::units::{dvm_hw_on, mask_hw_on, mask_map, mask_map_set, zone_hw_on};
use super::cores;
#[cfg(any(target_os = "linux", test))]
use crate::board::policy::capture::Takeover;
#[cfg(target_os = "linux")]
use crate::board::Shared;
#[cfg(any(target_os = "linux", test))]
use crate::board::Slow;
#[cfg(any(target_os = "linux", test))]
use crate::board::{lock, HwShared};
#[cfg(any(target_os = "linux", test))]
use oos_hal::dho::seq::Settings;
#[cfg(any(target_os = "linux", test))]
use oos_hal::dho::{afe, hz};
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::Mutex;

/// `seq::execute` on the loop's unit: the steps with their AFE steps, the read into a new buffer.
#[cfg(any(target_os = "linux", test))]
fn execute<P: port::Port>(
    steps: &[oos_hal::dho::seq::Step],
    bar: &mut P::Bus,
    afe: Option<&mut P::Afe>,
    c2h: &mut P::Stream,
    lines: &mut P::Lines,
    clock: &mut P::Clock,
) -> Result<Vec<u8>, oos_hal::dho::seq::Error> {
    let mut dma = oos_hal::dho::bus::DmaBuf::new();
    oos_hal::dho::seq::execute_on(steps, bar, afe, c2h, lines, &mut dma, clock, |_| {}, || false)?;
    Ok(dma.into_vec())
}

/// A line for the status of the acquisition (the log, and System info).
#[cfg(any(target_os = "linux", test))]
fn report(out: &HwShared, s: String) {
    eprintln!("oos-ui hw: {}", s);
    lock(out).status = s;
}

/// The time from `t` to `now`, both microseconds of the loop's clock.
#[cfg(any(target_os = "linux", test))]
fn since(now: u64, t: u64) -> std::time::Duration {
    std::time::Duration::from_micros(now.saturating_sub(t))
}

/// Starts the acquisition thread (`app_mask` = channel set the stock system left behind; `program_afe` = OOS sets the
/// AFEs from the UI channel settings, else they keep the stock set-up and the UI V/div must match it).
#[cfg(target_os = "linux")]
pub fn spawn(app_mask: u32, program_afe: bool, cal_dir: String, start_up: Option<String>) -> HwShared {
    use oos_hal::dho::bus::{Bar1, Bus, FPGA_VERSION};
    let shared: HwShared = Arc::new(Mutex::new(Shared::default()));
    let out = shared.clone();
    std::thread::spawn(move || {
        crate::placement::place(crate::placement::Role::Hw);
        crate::placement::realtime();
        // every wait and every time of the loop on one clock (ADR 0053): the system's here, a host run's in a test
        let mut clock = oos_hal::dho::boot::SysClock::default();
        let status = |s: String| report(&out, s);
        // started with the start-up (rcS): nothing of the hardware is touched before its `end` line
        if let Some(path) = &start_up {
            if !wait_start_up(&mut clock, || std::fs::read_to_string(path).unwrap_or_default(), &out) {
                return;
            }
        }
        let mut bar = match Bar1::open() {
            Ok(b) => b,
            Err(e) => return status(format!("/dev/xdma0_bypass: {}", e)),
        };
        let v = bar.rd(0x4000);
        lock(&out).fpga_version = v;
        if v != FPGA_VERSION {
            return status(format!("unexpected FPGA version {:#x}, not touching it", v));
        }
        let c2h = match std::fs::File::open("/dev/xdma0_c2h_0") {
            Ok(f) => f,
            Err(e) => return status(format!("/dev/xdma0_c2h_0: {}", e)),
        };
        let afe_bus = if program_afe {
            match afe::GpioAfe::open() {
                Ok(b) => Some(b),
                Err(e) => return status(format!("AFE GPIO: {}", e)),
            }
        } else {
            None
        };
        let lines = oos_hal::dho::lines::UnitLines;
        let hw = port::Hw { bar, c2h, afe: afe_bus, lines, clock, port: port::Scope };
        run(hw, app_mask, program_afe, cal_dir, out, || true);
    });
    shared
}

/// The wait for the start-up (rcS, `oos_hal::bootstatus`): its status file, given by `read`, read again every 100 ms of
/// `clock` until its `end` line, written after oos-fpgad cold-boot exited (its GPIO lines are free then). False when
/// the start-up stopped (`abort`): the status line says why, and the hardware is not touched.
#[cfg(any(target_os = "linux", test))]
fn wait_start_up(clock: &mut impl oos_hal::dho::boot::Clock, mut read: impl FnMut() -> String, out: &HwShared) -> bool {
    report(out, "waiting for the start-up".into());
    loop {
        match oos_hal::bootstatus::parse(&read()).finished {
            Some(Ok(())) => return true,
            Some(Err(e)) => {
                report(out, format!("acquisition hardware not started: {}", e));
                return false;
            }
            None => clock.sleep_us(100000),
        }
    }
}

/// The acquisition loop on the unit `hw` (ADR 0053): the screen's settings to the FPGA, its records to the screen,
/// every wait and every time on `hw.clock`. `spawn` gives it the scope; it names none of the scope's own types.
#[cfg(any(target_os = "linux", test))]
fn run<P: port::Port>(
    hw: port::Hw<P>,
    app_mask: u32,
    program_afe: bool,
    cal_dir: String,
    out: HwShared,
    mut keep_going: impl FnMut() -> bool,
) {
    let mut l = Loop::new(hw, app_mask, program_afe, cal_dir, out);
    // one pass per call of `keep_going`: always on the scope, a counted number in a host run
    while keep_going() {
        l.pass();
    }
}

/// What the acquisition loop owns between passes: the unit's sides, the options of the run, the calibration, the
/// shadow state and the state of each part of the loop. `new` is the set-up before the first pass, `pass` one pass.
#[cfg(any(target_os = "linux", test))]
struct Loop<P: port::Port> {
    bar: P::Bus,
    c2h: P::Stream,
    afe_bus: Option<P::Afe>,
    lines: P::Lines,
    clock: P::Clock,
    unit: P,
    /// OOS sets the AFEs from the UI channel settings (`spawn`)
    program_afe: bool,
    /// the folder of the calibration files
    cal_dir: String,
    /// OOS's calibration folder with its selection record (`calfile::OOS_CAL_DIR`)
    oos_dir: String,
    out: HwShared,
    cal: Option<afe::Cal>,
    cal_adc: Option<oos_hal::dho::adc::CalAdc>,
    /// the selection of OOS's calibration set `cal` and `cal_adc` were read from (`load_cal`)
    cal_sel: oos_hal::dho::calfile::Selected,
    /// the core trim, with the matched core offsets (`trim.rs`)
    trim: TrimRun,
    /// LA pod zero codes (cal_la.hex, read only)
    la_cal: oos_hal::dho::la::Cal,
    state: oos_hal::dho::seq::State,
    /// the configuration applied, roll or scan, the configurations counted, the hardware average (`config.rs`)
    config: ConfigRun,
    n: u64,
    /// roll and scan: the stream between passes (`slow.rs`)
    slow: SlowRun,
    /// the built-in generator: its calibration, its lines, the request applied (`afg.rs`)
    afg: AfgRun<P::Gen>,
    xadc_at: Option<u64>,
    /// STOP: the last batch, the view last read for, and whether arming is paused (`stop.rs`)
    stop: StopRun,
    /// the batches: their buffers, raw reads, frames left out and the batch read last (`batch.rs`)
    batch: BatchRun,
    /// the learnt offsets of the ADC cores (`cores`)
    cores: super::cores::Cores,
    /// the batch armed ahead (`prearm_on`) and the SINGLE stamp it was armed under
    armed: plan::Armed,
    /// the hardware segmented recording in progress or read back
    segrun: Option<SegRun>,
    /// the frequency counter: what runs since when, and the readings so far
    counting: Option<(crate::board::CounterWant, u64)>,
    count_n: u64,
    /// the mask/zone unit's stall guard
    guard: UnitGuard,
    /// C2H reads the FPGA did not finish, and the wait before the next arm (`dmafault.rs`)
    dma: dmafault::DmaFault,
    /// the measure unit's side jobs: the DVM block, the levels, the debug slots (`units.rs`)
    units: UnitJobs,
}

/// The pass's handles of the loop `$l` for a part of it (`slow::Io`), with the stamp `$stamp`.
#[cfg(any(target_os = "linux", test))]
macro_rules! io {
    ($l:ident, $stamp:expr) => {
        slow::Io {
            state: &mut $l.state,
            bar: &mut $l.bar,
            c2h: &mut $l.c2h,
            clock: &mut $l.clock,
            out: &$l.out,
            n: &mut $l.n,
            stamp: $stamp,
        }
    };
}

#[cfg(any(target_os = "linux", test))]
impl<P: port::Port> Loop<P> {
    /// The set-up before the first pass: the calibration files of `cal_dir` (the front ends', the ADC's with the core
    /// trim's overlay, the LA pod's zero codes), the shadow state handed over from the channel set `app_mask`, and the
    /// parts of the loop with nothing done yet.
    fn new(hw: port::Hw<P>, app_mask: u32, program_afe: bool, cal_dir: String, out: HwShared) -> Loop<P> {
        use oos_hal::dho::boot::Clock;
        use oos_hal::dho::seq;
        let status = |s: String| report(&out, s);
        let port::Hw { bar, c2h, afe: afe_bus, lines, mut clock, port: unit } = hw;
        let oos_dir = oos_hal::dho::calfile::OOS_CAL_DIR.to_string();
        let (sel, cal, mut cal_adc) = load_cal(&oos_dir, &cal_dir);
        let cal = match cal {
            Some((c, from)) => {
                status(format!(
                    "calibration: {}",
                    from.iter().map(|(n, d)| format!("{} from {}", n, d)).collect::<Vec<_>>().join(", ")
                ));
                Some(c)
            }
            None => None,
        };
        report_rejected(&out, &sel);
        let cal_sel = sel.selected;
        // the core trim, with the matched core offsets: only with `cal.core_offset = tight` (key off = the cal_adc.hex
        // above, unchanged; `trim.rs`)
        let trim = TrimRun::new(cal_adc.as_mut());
        // LA pod zero codes (cal_la.hex, read only); without the file the middle of the DAC range (la.md 8.1)
        let la_cal = if oos_hal::model::platform().caps.la {
            oos_hal::dho::la::Cal::load(&cal_dir).unwrap_or_else(|| {
                status("cal_la.hex not found: LA thresholds with the zero code 0x2180".into());
                oos_hal::dho::la::Cal { zero: [0x2180; 2] }
            })
        } else {
            oos_hal::dho::la::Cal::default()
        };
        // the program before this one may have left the ADC in the mode of any channel set
        let state = seq::State::handover(app_mask, cal_adc.as_ref()).mode_unknown();
        let slow = SlowRun::new(clock.now_us());
        let afg = AfgRun::<P::Gen>::new(&cal_dir);
        Loop {
            bar,
            c2h,
            afe_bus,
            lines,
            clock,
            unit,
            program_afe,
            cal_dir,
            oos_dir,
            out,
            cal,
            cal_adc,
            cal_sel,
            trim,
            la_cal,
            state,
            config: ConfigRun::default(),
            n: 0,
            slow,
            afg,
            xadc_at: None,
            stop: StopRun::default(),
            batch: BatchRun::default(),
            cores: super::cores::Cores::default(),
            armed: Default::default(),
            segrun: None,
            counting: None,
            count_n: 0,
            guard: UnitGuard::default(),
            dma: dmafault::DmaFault::default(),
            units: UnitJobs::default(),
        }
    }

    /// One pass of the loop: the board readings, a self-calibration asked for, the generator, the UI's request, STOP,
    /// the configuration on a change, the side jobs, then roll and scan, the segments or a batch. A `return` ends the
    /// pass where the loop's `continue` did.
    fn pass(&mut self) {
        use oos_hal::dho::boot::Clock;
        // Calibration owns the FPGA and AFEs; AfgRun::apply disarms capture and aborts segments on a change.
        // Both touch the capture path, so pending requests wait with configuration during recovery and backoff.
        let (recovering, line) = self.dma.service(&mut self.state, &mut self.bar, &mut self.clock);
        if let Some(line) = line {
            report(&self.out, line);
        }
        if recovering {
            let mut g = lock(&self.out);
            if g.hold {
                g.final_ack = g.final_req;
            }
            return;
        }
        if !self.recover_disarm() {
            return;
        }
        let last_read = self.batch.fresh.take();
        counter_tick(&mut self.bar, &mut self.clock, &self.out, &mut self.counting, &mut self.count_n);
        self.poll_board_readings();
        // self-calibration (selfcal.rs): owns the FPGA and the AFEs until it is done; the result goes to /oos/cal
        // (the request is taken in its own statement: a lock in the `if let` scrutinee would be held for the whole
        // run, and the cancel check and the UI would wait on it forever)
        let req = lock(&self.out).cal_req.take();
        if let Some((chans, zero, adc_cores)) = req {
            self.calibrate(&chans, zero, adc_cores);
            return;
        }
        // built-in generator (`afg.rs`): a changed request applied
        let (afg_want, stamp_now) = {
            let g = lock(&self.out);
            (g.afg[0], g.stamp)
        };
        self.afg.apply(afg_want, &mut self.unit, io!(self, stamp_now), &mut self.armed, &mut self.segrun);
        // read with the generator request; the settings read below are as new or newer
        let stamp = stamp_now;
        let now_us = self.clock.now_us();
        let Some(req) = Request::read(
            &self.out,
            &mut self.guard,
            now_us,
            self.la_cal,
            self.program_afe,
            self.config.current.as_ref().map(|c| &c.0),
        ) else {
            disarm(&mut self.armed, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock);
            self.clock.sleep_us(50000);
            return;
        };
        // A publication between the generator snapshot and the request belongs to the next pass.
        if req.stamp != stamp {
            disarm(&mut self.armed, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock);
            return;
        }
        // a STOP while a batch of the live compression is armed ahead (`acq.flow`): this pass reads that
        // batch as a RUN would, arming nothing after it, and the hold comes on the next pass, with the batch's newest
        // frame still in the ring for its raw read and the views after it (the wait is cut as for any STOP)
        let defer = !self.stop.paused && lock(&self.out).hold && self.armed.compressed_ahead(stamp);
        let Some((hold, final_req)) = (match defer {
            true => Some((false, lock(&self.out).final_req)),
            false => self.hold_step(last_read.as_ref(), &req.want, stamp),
        }) else {
            return;
        };
        if self.armed.unconfirmed {
            self.clock.sleep_us(20_000);
            return;
        }
        // A held edit changes the view, not the applied hardware. After calibration (or at startup),
        // configure once so side units have real applied settings to use.
        if (!hold || self.config.current.is_none()) && !self.configure(&req) {
            return;
        }
        // `configure` returns true only with a configuration in `current`: the one it kept or the one it applied
        let Some((s, p)) = self.config.current.clone() else {
            unreachable!("configure() returned true without a configuration")
        };
        let mode = self.config.mode;
        // Side units describe the applied hardware while held, never the pending edit's identity.
        let applied_stamp = if hold { self.config.stamp } else { stamp };
        // a hardware segment recording in the FPGA: the measure unit (DVM, levels, slots) and the ADC core offsets
        // wait until it has ended. `disarm` does not stop it, and a write in between would change the segments
        // still to come (H4 of the 0.1.13 review)
        let seg_recording = self.segrun.as_ref().is_some_and(|r| r.recording);
        // the measure unit's side jobs (`units.rs`) and the core trim (`trim.rs`), in this order: the DVM block,
        // the levels for the auto set-up, the core trim of the current configuration, the debug slots and :TFORce
        self.units.dvm(io!(self, applied_stamp), &mut self.armed, &s, self.config.configs, seg_recording);
        self.units.levels(io!(self, applied_stamp), &mut self.armed, &s, mode, seg_recording);
        // The core trim writes ADC offsets: it waits in STOP and while a completed SINGLE's record is the one shown and
        // read again, for the next RUN or SINGLE, as the record was taken with the offsets before it.
        if !hold && single_wants_more(&s, self.batch.single_done, stamp) {
            self.trim.step(
                io!(self, stamp),
                &mut self.armed,
                self.cal_adc.as_mut(),
                mode,
                seg_recording,
                self.afg.on(),
            );
        }
        self.units.slots_and_force(io!(self, stamp), &mut self.armed, mode, seg_recording);
        if self.armed.unconfirmed {
            return;
        }
        // RUN or SINGLE after a STOP, in every mode: not before the stopped run is proven torn down (ADR 0098)
        if !self.start_gate(hold, &req.asked, stamp) {
            return;
        }
        let stop_view = lock(&self.out).stop_view;
        match stop_view {
            Some(v) if hold && mode == Slow::Off && self.armed.retained.is_some() => {
                if let Err(e) = self.stop.view::<P>(v, io!(self, stamp), &self.armed, &mut self.lines, &mut self.cores)
                {
                    self.read_failed(e);
                }
                return;
            }
            _ => self.stop.no_view(),
        }
        let status = |s: String| report(&self.out, s);
        if mode != Slow::Off {
            disarm(&mut self.armed, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock);
            if self.armed.unconfirmed {
                return;
            }
            match self.slow.step(mode, &s, &p, io!(self, stamp), &status) {
                Ok(true) => self.dma.read_ok(),
                Ok(false) => {}
                Err(e) => self.capture_failed(oos_hal::dho::seq::Error::Dma {
                    kind: e.kind(),
                    detail: format!("roll/scan: {}", e),
                }),
            }
            return;
        }
        self.slow.stop(&mut self.state, &mut self.bar);
        if s.segments.is_some() {
            self.step_segments(&s, &p, stamp);
            return;
        }
        self.batch_pass((&s, &p), &req, (hold, final_req), (stamp, last_read));
    }

    /// STOP (`stop.rs`) at the top of a pass, in every mode: the hold, once, with the newest frame read raw where it is
    /// wanted (the views are read again from the stored record later in the pass), and what the hardware confirmed of
    /// it; a hold also ends the takeover deadline of the SINGLE completed under `stamp`, and a request (`want`), held
    /// or not, that no longer shows that SINGLE ends its takeover and its deadline. The screen's hold and final-frame
    /// request as read; None when a failed read ends the pass.
    fn hold_step(&mut self, last_read: Option<&batch::Fresh>, want: &Settings, stamp: u64) -> Option<(bool, u64)> {
        let (hold, final_req, deep_want) = {
            let g = lock(&self.out);
            (g.hold, g.final_req, g.deep_raw)
        };
        if single_wants_more(want, self.batch.single_done, stamp) {
            // the request no longer shows the completed SINGLE (a RUN, a SINGLE, an edit with a new stamp, held or not;
            // roll, scan and segments included): its takeover and its deadline are over
            self.batch.single_wait = None;
            self.stop.set_takeover(Takeover::None);
        } else if hold && self.batch.single_wait.is_some_and(|(st, _)| st == stamp) {
            // the screen holds: it took the record of the SINGLE completed under this press, whose deadline ends here
            // (also on the passes that only read views again)
            self.batch.single_wait = None;
            self.stop.set_takeover(Takeover::Taken);
        }
        if !hold {
            // a RUN or SINGLE taken: what the hardware confirmed of the STOP before is over
            self.stop.running();
        }
        if hold && self.stop.paused && !self.armed.unconfirmed {
            // a STOP while arming is still paused from the one before (roll, scan, segments, or a RUN that waited at
            // the start gate): nothing was armed since, so nothing to stop
            self.stop.confirm(false, false, &self.out);
        }
        if hold && (!self.stop.paused || self.armed.unconfirmed) {
            let pulse = self.armed.is_some() || self.armed.unconfirmed;
            let held = self.stop.hold(
                io!(self, stamp),
                &mut self.armed,
                last_read,
                &mut self.batch.raw_dma,
                &mut self.cores,
                (final_req, deep_want),
            );
            self.stop.confirm(pulse, self.armed.unconfirmed, &self.out);
            if let Err(e) = held {
                self.read_failed(e);
                return None;
            }
        }
        Some((hold, final_req))
    }

    /// A completed SINGLE (`single_wants_more` false for `b`): nothing armed while the screen takes its record, one
    /// diagnosis of a missed takeover (`BatchRun::check_single_wait`). False when the pass arms.
    fn single_complete(&mut self, b: &Settings, stamp: u64) -> bool {
        use oos_hal::dho::boot::Clock;
        if single_wants_more(b, self.batch.single_done, stamp) {
            // a RUN or SINGLE arms: the takeover of an earlier SINGLE is over, and so is its deadline
            self.batch.single_wait = None;
            self.stop.set_takeover(Takeover::None);
            return false;
        }
        let waiting = self.batch.single_wait.is_some();
        self.batch.check_single_wait(self.clock.now_us(), &self.out);
        if waiting && self.batch.single_wait.is_none() {
            self.stop.set_takeover(Takeover::Missed);
        }
        disarm(&mut self.armed, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock);
        self.clock.sleep_us(2000);
        true
    }

    fn step_segments(&mut self, s: &Settings, p: &hz::Params, stamp: u64) {
        use oos_hal::dho::boot::Clock;
        disarm(&mut self.armed, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock);
        if self.armed.unconfirmed {
            return;
        }
        // the display read of a segment already read back acquires nothing: its failure is no lost capture
        let mut shown = false;
        match seg_step(&mut self.segrun, (s, p), &mut self.batch.dma, io!(self, stamp), &mut shown) {
            Ok(true) => self.dma.read_ok(),
            Ok(false) => {}
            Err(e @ oos_hal::dho::seq::Error::Dma { .. }) if shown => self.read_failed(e),
            Err(e @ oos_hal::dho::seq::Error::Dma { .. }) => self.capture_failed(e),
            Err(e) => {
                report(&self.out, format!("segments: {}", e));
                seg_abort(&mut self.segrun, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock, &self.out);
                self.clock.sleep_us(200000);
            }
        }
    }

    fn poll_board_readings(&mut self) {
        use oos_hal::dho::boot::Clock;
        use oos_hal::dho::lines::Lines;
        // FPGA die temperature and VCCINT for the System info page (one register read, about once a second)
        let now = self.clock.now_us();
        if self.xadc_at.is_none_or(|t| since(now, t) >= std::time::Duration::from_secs(1)) {
            self.xadc_at = Some(now);
            let x = oos_hal::dho::board::read_xadc(&mut self.bar);
            lock(&self.out).xadc = x;
            // LA probe detect, also with the LA off: without a probe it cannot be switched on
            if oos_hal::model::platform().caps.la {
                let p = self.lines.la_probe().ok();
                lock(&self.out).la_probe = p;
            }
        }
    }

    /// Self-calibration (selfcal.rs) of the channels `chans`, the AFE zero too with `zero`, the ADC cores first with
    /// `adc_cores`: nothing armed, no segments recorded, no stream; the tables read again first when the selection
    /// changed since they were read (`cal_resolve`), the new tables loaded when it succeeded, and the next pass
    /// configures again. The result goes to `Shared::cal_result`.
    fn calibrate(&mut self, chans: &[usize], zero: bool, adc_cores: bool) {
        disarm(&mut self.armed, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock);
        if self.armed.unconfirmed {
            lock(&self.out).cal_result = Some(Err("self-cal: acquisition stop unconfirmed".into()));
            return;
        }
        seg_abort(&mut self.segrun, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock, &self.out);
        self.slow.stop(&mut self.state, &mut self.bar);
        // the selection the run measures against and is based on: a set published by another during the run is not
        // overwritten
        let before = self.cal_resolve();
        let status = |s: String| report(&self.out, s);
        let res = match (self.afe_bus.as_mut(), self.cal.as_ref()) {
            (Some(afe), Some(c)) => {
                let cancel_out = self.out.clone();
                let cancel = move || lock(&cancel_out).cal_cancel;
                let mut unit = oos_hal::dho::selfcal::Unit {
                    bar: &mut self.bar,
                    afe,
                    c2h: &mut self.c2h,
                    lines: &mut self.lines,
                    clock: &mut self.clock,
                    state: &mut self.state,
                    cal: c,
                    cal_adc: self.cal_adc.as_ref(),
                    cancel: &cancel,
                    adc_new: None,
                };
                let adc_base = if adc_cores { self.cal_adc.as_ref() } else { None };
                self_cal(&mut unit, c, adc_base, (chans, zero), (&self.cal_dir, before), &self.out)
            }
            _ => Err("self-cal needs the AFE bus (--afe) and the calibration files".into()),
        };
        status(format!(
            "self-cal CH{:?}: {}",
            chans.iter().map(|c| c + 1).collect::<Vec<_>>(),
            match &res {
                Ok(s) => format!("done, {}", s),
                Err(e) => format!("failed: {}", e),
            }
        ));
        // the new tables take effect at the next set-up; also after a publication that failed once its set was
        // selected (the last directory sync), or when another publication changed the selection, as every later
        // reader takes that set
        if res.is_ok() || oos_hal::dho::calfile::selection(&self.oos_dir).selected != before {
            let t = load_cal(&self.oos_dir, &self.cal_dir);
            self.use_cal(t);
        }
        self.config.current = None;
        self.armed.retained = None;
        let mut g = lock(&self.out);
        (g.cal_progress, g.cal_result, g.cal_cancel) = (None, Some(res), false);
    }

    /// A self-calibration's start: the selection resolved once, and the tables read again from it (`load_cal_from`)
    /// when the tables in use were read from another (a publication since the loop read them) or it is not followed
    /// (its note, which the status line shows again). The selection the run measures against and is based on: on the
    /// older tables, `publish` would refuse its result only after the whole run.
    fn cal_resolve(&mut self) -> oos_hal::dho::calfile::Selected {
        let sel = oos_hal::dho::calfile::selection(&self.oos_dir);
        if sel.selected != self.cal_sel || sel.note.is_some() {
            report(&self.out, format!("self-cal: calibration tables read again from {}", sel.dir));
            let t = load_cal_from(sel, &self.cal_dir);
            self.use_cal(t);
        }
        self.cal_sel
    }

    /// The tables `t`, read from one resolution of the selection (`load_cal`), in use from now: a selection that was
    /// not followed on the status line, and the core trim's matched offsets over the new trims (every mode is matched
    /// again from there).
    fn use_cal(&mut self, (sel, cal, cal_adc): CalTables) {
        report_rejected(&self.out, &sel);
        (self.cal_sel, self.cal, self.cal_adc) = (sel.selected, cal.map(|(c, _)| c), cal_adc);
        self.trim.recalibrated(self.cal_adc.as_mut());
    }

    /// `read_failed` of a read that acquires (a batch, roll or scan, hardware segments, not STOP's view of the record
    /// it holds): what the FPGA recorded is lost, and how many frames is unknown (`pipe::Counters::unknown`).
    fn capture_failed(&mut self, e: oos_hal::dho::seq::Error) {
        crate::board::pipe::Counters::add(&self.batch.counters.unknown, 1);
        self.read_failed(e);
    }

    /// Every reader abandons capture state on a transfer failure; only recovery may disarm before the next capture.
    fn read_failed(&mut self, e: oos_hal::dho::seq::Error) {
        use oos_hal::dho::boot::Clock;
        let oos_hal::dho::seq::Error::Dma { kind, detail } = e else {
            report(&self.out, e.to_string());
            return;
        };
        self.stop.no_view();
        self.batch.fresh = None;
        // the ring is recovered: its next batch is judged as one after a change (the checks of ADR 0118)
        self.batch.stood = None;
        self.armed = plan::Armed::default();
        let failed_run = self.segrun.take().map(|r| r.run);
        // Roll also needs its mode bits and stream length restored before SCU recovery.
        self.slow.stop(&mut self.state, &mut self.bar);
        self.slow = SlowRun::new(self.clock.now_us());
        self.config.current = None;
        let mut g = lock(&self.out);
        // Recovery abandons the ring record; a pending view must not block reconfiguration.
        g.stop_view = None;
        if g.seg.running || g.seg.phase != crate::board::SegPhase::Idle {
            // Keep completed segment readings and the last shown record after a failed transfer.
            g.seg.phase = crate::board::SegPhase::Done;
            if let Some(run) = failed_run {
                g.seg.done_run = run;
            }
            // A newer RUN may have arrived while the abandoned transfer was in progress.
            if failed_run.is_none_or(|run| run == g.seg.run) {
                g.seg.running = false;
            }
            g.seg.want = None;
        }
        drop(g);
        if kind == std::io::ErrorKind::TimedOut {
            if let Some(line) = self.dma.timeout(self.clock.now_us(), &detail) {
                report(&self.out, line);
            }
        } else {
            self.dma.failed(self.clock.now_us());
            report(&self.out, detail);
        }
    }

    /// RUN or SINGLE after a STOP (`stop.paused`, not `hold`): true when the workers prove that no read-out buffer of
    /// the stopped run is still with a reader (`Workers::teardown`). Else the thread waits for them as before a batch
    /// (`plan::wait_for_workers`: a look every 250 us, drawing their frames meanwhile, at most `ADMIT_WAIT_US` = 200 ms
    /// a pass), cut at once by what cuts a batch's wait (`cut_wait`: new settings, another STOP, a view read in STOP);
    /// false when they still could not: nothing is armed this pass, and the first such pass of a STOP logs it. True
    /// while not paused, and in STOP, after which the next RUN logs its own wait.
    fn start_gate(&mut self, hold: bool, asked: &(Option<Settings>, Slow), stamp: u64) -> bool {
        if hold && self.stop.paused {
            self.stop.held();
        }
        let Some(x) = crate::board::pipe::workers().filter(|_| self.stop.paused && !hold) else { return true };
        if x.teardown().is_err() {
            let (out, helper, held) = (&self.out, &mut self.batch.helper, std::cell::Cell::new(0));
            let cut = || cut_wait(out, asked, stamp, 0, &held, false);
            plan::wait_for_workers(&mut self.clock, || x.teardown().is_ok(), || x.help(helper), cut);
            x.help_done(&mut self.batch.helper);
        }
        match self.stop.gate(x.teardown()) {
            Ok(()) => {
                // a line of a wait, of this STOP or an earlier one, is over (`Shared::status`; stderr keeps it)
                let mut g = lock(&self.out);
                if g.status.starts_with(stop::WAITS) {
                    g.status.clear();
                }
                true
            }
            Err(line) => {
                if let Some(line) = line {
                    report(&self.out, line);
                }
                false
            }
        }
    }

    /// A pass of normal acquisitions with the settings `s` configured as `p` (`sp`), as `req` asked for them, with
    /// `hold` and the final-frame request of STOP read at the top of the pass: in STOP nothing is armed; else, when
    /// SINGLE wants more, the average cleared when asked, one batch armed (or armed ahead), waited for and read.
    /// `last_read`: the batch the previous pass read (`BatchRun::fresh`), still the one a STOP reads again when this
    /// pass arms and reads nothing because the workers did not fund it.
    fn batch_pass(&mut self, sp: (&Settings, &hz::Params), req: &Request, stop: (bool, u64), at: (u64, Option<Fresh>)) {
        use oos_hal::dho::boot::Clock;
        use oos_hal::dho::seq;
        let ((s, p), (hold, final_req), avg_clear, (stamp, last_read)) = (sp, stop, req.avg_clear, at);
        // STOP, after the hold above: no arming until RUN or SINGLE (the UI's final-frame request is answered there)
        if hold {
            lock(&self.out).final_ack = final_req;
            self.clock.sleep_us(5000);
            return;
        }
        if std::mem::take(&mut self.stop.paused) {
            // RUN or SINGLE: the frames of the batch before the STOP are not new
            lock(&self.out).discard_queue(crate::board::pipe::Cause::ObsoleteView, crate::board::pipe::counters());
        }
        let next = batch_plan(s, p);
        let mut b = next.clone();
        if self.single_complete(&b, stamp) {
            return;
        }
        let status = |s: String| report(&self.out, s);
        // hardware average: CLEAR, RUN or SINGLE start it over (nothing is armed ahead in this mode)
        if let Some((tr, seen, logged)) = self.config.avg.as_mut().filter(|a| a.1 != avg_clear) {
            disarm(&mut self.armed, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock);
            if self.armed.unconfirmed {
                return;
            }
            if let Err(e) = execute::<P>(
                &self.state.avg_clear_steps(),
                &mut self.bar,
                None,
                &mut self.c2h,
                &mut self.lines,
                &mut self.clock,
            ) {
                status(format!("average clear: {}", e));
            }
            tr.reset();
            (*seen, *logged) = (avg_clear, 0);
        }
        // the deposit workers' admission (ADR 0088 decision 2, ADR 0081): a long batch arms no more frames than they
        // draw in seven eighths of a screen step less what they have yet to claim; a batch armed ahead with these
        // settings keeps the count and the admission it was armed with
        let pipe = crate::board::pipe::workers();
        let admitting = plan::admitting(&b, self.config.avg.is_some());
        let kept =
            self.armed.as_ref().filter(|(a, st)| *st == stamp && Settings { frames: a.frames, ..b.clone() } == *a);
        // one batch: arm, let the ring fill after the first frame until the batch's slot in the step it is meant for
        // (`plan::planned_fill`; without one up to 25 ms, none when a record is that long), one play, one read
        // armed ahead with these settings and since the last SINGLE press: only the wait is left
        let ahead = kept.map(|(a, _)| a.frames);
        if let Some(frames) = ahead {
            b.frames = frames;
        }
        let ahead = ahead.is_some();
        if !ahead {
            disarm(&mut self.armed, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock);
        }
        if self.armed.unconfirmed {
            return;
        }
        // new settings, a view read in STOP, or the STOP itself (`hold`): a wait for a trigger ends at once. The
        // UI waits for the thread to hold before it takes the record of the STOP as its last (#24); in Normal
        // without a trigger that wait was the whole `STOP_FINAL_WAIT`
        let asked = &req.asked;
        let (grace, held) = (plan::hold_grace_looks(&b, p), std::cell::Cell::new(0u32));
        let (changed, workers_changed) = cut_waits(self.out.clone(), asked, stamp, grace, &held);
        // the read waits until the workers fund it: a fresh arm before it is armed, one armed ahead before its read
        if let Some(x) = admitting {
            let (clock, helper) = (&mut self.clock, &mut self.batch.helper);
            if !plan::fund(clock, helper, &mut self.armed, (x, &mut b, p, ahead, stamp), &workers_changed) {
                self.batch.fresh = last_read;
                return;
            }
        }
        self.armed.track(b.clone(), stamp);
        // the fill against the batch's slot (#998), this thread drawing for the workers where a frame fits
        let slot = plan::Slot::new(&self.armed, stamp, self.clock.now_us(), self.state.armed_at_us.filter(|_| ahead));
        if self.dma.stall_due() {
            self.batch.dma.stall_next_read();
        }
        let t_batch = self.clock.now_us();
        // the stage clocks of the batch (ADR 0088 decision 7): its read, then its intake, one mark each per batch read
        let mut mark = crate::stages::Mark::now();
        let got = seq::acquire_batch_planned(
            &mut self.state,
            &b,
            p,
            &mut self.bar,
            &mut self.c2h,
            &mut self.batch.dma,
            &mut self.clock,
            ahead,
            |now| slot.fill(p, now),
            |_| {},
            changed,
            plan::help_in_fill(pipe, &mut self.batch.helper, (&slot, b.frames)),
        );
        if let Ok(count) = got {
            mark.lap_in(crate::stages::Stage::Read, self.batch.clocks);
            slot.read_done(&mut self.armed.read, stamp, self.clock.now_us(), count);
        }
        let batch_ms = since(self.clock.now_us(), t_batch).as_secs_f32() * 1e3;
        if let Some(x) = pipe {
            x.help_done(&mut self.batch.helper);
        }
        match got {
            Ok(count) => {
                self.batch.clocks.payload().add(count as u64, self.batch.dma.data().len() as u64);
                // the intake from here: what this thread drew for the workers, handed on above, is not part of it
                let mut intake = crate::stages::Mark::now();
                self.batch.reserved = self.armed.consumed();
                let held = batch::Held {
                    armed: &mut self.armed,
                    avg: &mut self.config.avg,
                    cores: &mut self.cores,
                    guard: &mut self.guard,
                };
                self.batch.take::<P>(io!(self, stamp), &mut self.lines, (&b, p, count, batch_ms), &next, held);
                if self.batch.single_wait.is_some_and(|(st, _)| st == stamp) {
                    self.stop.set_takeover(Takeover::Waiting);
                }
                // read and not fed: the admission goes back unused
                std::mem::take(&mut self.batch.reserved).unused();
                intake.lap_in(crate::stages::Stage::Intake, self.batch.clocks);
                self.dma.read_ok();
            }
            // A cancelled wait may already have written any programmed slot, even when DONE was cleared.
            Err(seq::Error::Other(e)) if e == seq::NEW_SETTINGS => {
                let pulse = self.armed.is_some() || self.armed.unconfirmed;
                disarm(&mut self.armed, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock);
                // a wait the STOP cut: this stop pulse is the STOP's
                if lock(&self.out).hold {
                    self.stop.confirm(pulse, self.armed.unconfirmed, &self.out);
                }
            }
            // the FPGA did not deliver the play: counted, logged now and then, configured anew; the next arm
            // starts with the stop sequence
            Err(e @ seq::Error::Dma { .. }) => self.capture_failed(e),
            Err(e) => {
                disarm(&mut self.armed, &mut self.state, &mut self.bar, &mut self.c2h, &mut self.clock);
                status(format!("acquire: {}", e));
                // the mask/zone unit stalled the arm: drop it for these settings (the next loop reconfigures)
                let unit = self.state.mask_ctrl().is_some() || self.state.zone_ctrl().is_some();
                if self.guard.batch(e.to_string().contains("no acquisition"), unit, unit_key(&b, mask_map())) {
                    status("mask/zone unit: no acquisition twice, software fallback for these settings".into());
                }
                self.clock.sleep_us(200000);
            }
        }
    }
}

/// The two stop conditions of a wait for a batch (`cut_wait`): for the looks of the FPGA's waits, every 10 ms (the arm
/// and the frame count), which use up a STOP's grace, and for the wait for the workers, every 250 us, which does not.
#[cfg(any(target_os = "linux", test))]
fn cut_waits<'a>(
    out: HwShared,
    asked: &'a (Option<Settings>, Slow),
    stamp: u64,
    grace: u32,
    held: &'a std::cell::Cell<u32>,
) -> (impl Fn() -> bool + 'a, impl Fn() -> bool + 'a) {
    let out2 = out.clone();
    (move || cut_wait(&out, asked, stamp, grace, held, true), move || cut_wait(&out2, asked, stamp, grace, held, false))
}

/// Whether the wait for a batch ends now: new settings at once; a STOP (`hold`) after `grace` looks at the frame count
/// (`look`; a deep record being recorded finishes first, `plan::hold_grace_looks` and `plan::hold_cuts`, issue #47),
/// `held` counting them; a view read in STOP at once.
#[cfg(any(target_os = "linux", test))]
fn cut_wait(
    out: &HwShared,
    asked: &(Option<Settings>, Slow),
    stamp: u64,
    grace: u32,
    held: &std::cell::Cell<u32>,
    look: bool,
) -> bool {
    let g = lock(out);
    if g.stamp != stamp || (g.want.as_ref(), g.slow) != (asked.0.as_ref(), asked.1) {
        return true;
    }
    if g.hold {
        return plan::hold_cuts(grace, held, look);
    }
    g.stop_view.is_some()
}

/// The front ends' calibration tables with the folder of each file (`afe::Cal::load_from`).
#[cfg(any(target_os = "linux", test))]
type AfeCal = (afe::Cal, Vec<(String, String)>);

/// The selection with the tables read from it (`load_cal`).
#[cfg(any(target_os = "linux", test))]
type CalTables = (oos_hal::dho::calfile::Selection, Option<AfeCal>, Option<oos_hal::dho::adc::CalAdc>);

/// The calibration tables (the front ends', with the folder of each file, and the ADC's) of OOS's selected set in
/// `oos_dir`, else of `cal_dir` (`afe::Cal::load`, `adc::CalAdc::load`), read from the selection resolved once, with
/// that selection: what a self-calibration on these tables is based on (`calfile::publish`), and its note.
#[cfg(any(target_os = "linux", test))]
fn load_cal(oos_dir: &str, cal_dir: &str) -> CalTables {
    load_cal_from(oos_hal::dho::calfile::selection(oos_dir), cal_dir)
}

/// `load_cal` from the selection `sel`, already resolved.
#[cfg(any(target_os = "linux", test))]
fn load_cal_from(sel: oos_hal::dho::calfile::Selection, cal_dir: &str) -> CalTables {
    let afe = afe::Cal::load_with(&sel.dir, cal_dir).ok();
    let adc = oos_hal::dho::adc::CalAdc::load_from(&sel.dir, cal_dir).ok();
    (sel, afe, adc)
}

/// A selection record that was not followed (`Selection::rejected`) on the status line, after the tables' sources.
#[cfg(any(target_os = "linux", test))]
fn report_rejected(out: &HwShared, sel: &oos_hal::dho::calfile::Selection) {
    if let Some(w) = sel.rejected() {
        eprintln!("oos-ui hw: {}", w);
        // appended, so the line before it (the calibration sources, a self-calibration's result) stays readable
        let mut o = lock(out);
        o.status = if o.status.is_empty() { w } else { format!("{}; {}", o.status, w) };
    }
}

/// Self-calibration (selfcal.rs) on `unit` with the tables `c`, the ADC cores first from `adc_base` when given, for
/// the channels and the AFE zero of `req`; the result published as a new set in /oos/cal (`calfile::publish`, based
/// on the selection the tables were read from). The progress goes to `out`; the line for the status when it is done.
#[cfg(any(target_os = "linux", test))]
fn self_cal(
    unit: &mut dyn oos_hal::dho::selfcal::CalHw,
    c: &afe::Cal,
    adc_base: Option<&oos_hal::dho::adc::CalAdc>,
    req: (&[usize], bool),
    (cal_dir, based_on): (&str, oos_hal::dho::calfile::Selected),
    out: &HwShared,
) -> Result<String, String> {
    let (chans, zero) = req;
    let prog_out = out.clone();
    let r = oos_hal::dho::selfcal::run_all_with(unit, c, adc_base, chans, zero, &mut |d, t, s| {
        lock(&prog_out).cal_progress = Some((d, t, s.to_string()));
    });
    match r {
        // a Cancel, or the close of the card (drain.rs), after the last measurement: nothing is published
        Ok(_) if lock(out).cal_cancel => Err("cancelled".into()),
        Ok(r) => oos_hal::dho::selfcal::save(&r, cal_dir, based_on).map(|set| {
            format!("{} configurations, largest change {:.2} %, saved {}", r.measured, r.worst * 100.0, set)
        }),
        Err(e) => Err(e),
    }
}
