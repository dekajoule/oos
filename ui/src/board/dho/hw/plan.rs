// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What the acquisition thread reads: arming ahead and disarming, the batch plan, frames left out of a batch,
//! the zone batch, the screen window of a deep record, and the reads again at STOP and for the deep
//! measurements. A new kind of read is planned here.

use super::decode::LIVE_READ;
use super::settings::raw_newest;
#[cfg(any(target_os = "linux", test))]
use crate::board::Frame;
use oos_hal::dho::hz;
use oos_hal::dho::seq::{self, Settings};

/// Sets `prearm_on` for the calling thread (tests: the live run, `liverun.rs`).
#[cfg(test)]
pub(super) fn force_prearm(on: Option<bool>) {
    PREARM_ON.force(on);
}

/// Arm the next batch before the decode of the current one (`seq::prearm`), so the decode is no longer dead time. On by
/// default since it was verified on the unit 2026-11-27 (DHO924S: the whole device test with it on, among it the stop
/// of an acquisition armed ahead and then not read at new settings, STOP, the generator, roll and scan, segments;
/// records a second with two channels at 5 ms/div 11.0 to 12.1, 2 ms/div 19.5 to 23.1, 1 ms/div 34 to 44). The way
/// back: `acq.prearm = off` in system.conf, or OOS_PREARM=0.
pub(super) fn prearm_on() -> bool {
    PREARM_ON.get()
}

pub(super) static PREARM_ON: crate::board::policy::Switch = crate::board::policy::Switch::unless(&PREARM_OFF);

pub(super) const PREARM_OFF: crate::sysconf::Flag =
    crate::sysconf::Flag { key: "acq.prearm", env: Some("OOS_PREARM"), on: "off" };

/// The armed write range and the retained ring slot share one owner. Every disarm invalidates the entire
/// programmed range, even if no completed frame was observed before the stop pulse. The workers' admission of the
/// armed batch (`admit`) lives as long as the range: a disarm drops it before the read, which cancels it.
#[derive(Default)]
pub(super) struct Armed {
    next: Option<(Settings, u64)>,
    reserved: crate::board::pipe::Reservation,
    pub(super) unconfirmed: bool,
    failed_disarms: u8,
    disarm_error: Option<seq::Error>,
    /// the record a STOP reads its views again from: the settings and record it was read as, its ring slot, and the
    /// stamp its batch went to the screen with (`Frame::captured`). The stamp is part of the record: it is set,
    /// replaced and cleared with it, whatever the pass in between did.
    pub(super) retained: Option<(Settings, hz::Params, u32, u64)>,
    /// the read of the batches of the current settings, as measured (`ReadCost`)
    pub(super) read: ReadCost,
    /// the stops of an armed range or of a failed one (`disarm`): a batch after one is read as after a change
    /// (the checks of ADR 0118, `BatchRun::stands`)
    pub(super) stops: u64,
    /// the batch armed ahead is one of the live compression (`acq.flow`, `compressed_ahead`)
    compressed: bool,
}

impl Armed {
    pub(super) fn as_ref(&self) -> Option<&(Settings, u64)> {
        self.next.as_ref()
    }

    pub(super) fn is_some(&self) -> bool {
        self.next.is_some()
    }

    pub(super) fn track(&mut self, settings: Settings, stamp: u64) -> &Settings {
        &self.next.insert((settings, stamp)).0
    }

    /// A batch of `count` frames of the settings `b`, record `p`, read under `stamp`: its newest record in the ring
    /// for a STOP's read again (`retained`, when there is one), with that stamp.
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn took(&mut self, b: &Settings, p: &hz::Params, count: u32, stamp: u64) {
        if count > 0 {
            self.retained = Some((b.clone(), *p, count - 1, stamp));
        }
    }

    /// The armed batch was read: its admission, its source stamped complete, for its feed (`BatchRun::reserved`).
    pub(super) fn consumed(&mut self) -> crate::board::pipe::Reservation {
        self.next = None;
        self.compressed = false;
        let mut r = std::mem::take(&mut self.reserved);
        r.read();
        r
    }

    /// The time left until the source of the armed batch is due (`Reservation::source_left_ns`), for its fill
    /// (`planned_fill`).
    pub(super) fn source_left_ns(&self) -> Option<u64> {
        self.reserved.source_left_ns()
    }

    /// The workers' admission of the batch being armed (`track`).
    pub(super) fn fund(&mut self, r: crate::board::pipe::Reservation) {
        self.reserved = r;
    }

    pub(super) fn needs_configure(&self) -> bool {
        self.failed_disarms >= 3
    }

    pub(super) fn take_disarm_error(&mut self) -> Option<seq::Error> {
        self.disarm_error.take()
    }

    /// A confirmed stop or successful full configuration ends the recovery.
    pub(super) fn confirmed(&mut self) {
        self.unconfirmed = false;
        self.failed_disarms = 0;
        self.disarm_error = None;
    }

    /// A batch of the live compression is armed ahead under `stamp` (`acq.flow`): a STOP reads it first
    /// and holds after it, so its newest frame stays in the ring for the STOP's raw read and the views after it
    /// (`Loop::pass`).
    pub(super) fn compressed_ahead(&self, stamp: u64) -> bool {
        self.compressed && self.next.as_ref().is_some_and(|(_, st)| *st == stamp)
    }

    fn invalidate(&mut self) -> bool {
        drop(std::mem::take(&mut self.reserved));
        self.compressed = false;
        let Some((s, _)) = self.next.take() else { return false };
        if self.retained.as_ref().is_some_and(|r| r.2 < s.frames.max(1)) {
            self.retained = None;
        }
        true
    }
}

/// Stops a tracked acquisition before another hardware operation. Never infer ring validity from DONE.
#[cfg(any(target_os = "linux", test))]
pub(super) fn disarm<B: oos_hal::dho::bus::Bus, R: std::io::Read, C: oos_hal::dho::boot::Clock>(
    armed: &mut Armed,
    state: &mut oos_hal::dho::seq::State,
    bar: &mut B,
    c2h: &mut R,
    clock: &mut C,
) {
    if armed.needs_configure() {
        return;
    }
    if armed.invalidate() || armed.unconfirmed {
        armed.stops += 1;
        match seq::disarm(state, bar, c2h, clock, |_| {}) {
            Ok(()) => armed.confirmed(),
            Err(e) => {
                armed.unconfirmed = true;
                armed.failed_disarms += 1;
                if armed.failed_disarms == 1 {
                    armed.disarm_error = Some(e);
                }
            }
        }
    }
}

/// Arms the successor from its uncapped plan with a fresh admission of the workers, while the batch just read keeps its
/// own settings. Both growth and shrinkage follow ADR 0081's rule. Its reservation is funded before its read, not
/// now: the readers still hold the batch before, and the arm overlaps their drawing as it did before the ledger
/// (`fund`). When the workers decline it, nothing is armed ahead (counted blocked).
#[cfg(any(target_os = "linux", test))]
pub(super) fn prearm<B: oos_hal::dho::bus::Bus, R: std::io::Read, C: oos_hal::dho::boot::Clock>(
    io: super::slow::Io<'_, B, R, C>,
    next: &Settings,
    p: &hz::Params,
    armed: &mut Armed,
) {
    let super::slow::Io { state, bar, c2h, clock, out, stamp, .. } = io;
    let mut next = next.clone();
    armed.read.view(crate::board::pipe::workers().and_then(|x| x.view_gen()));
    let read = armed.read.ask(stamp, crate::pacing::period_ns() / 1000);
    lift(&mut next, p, read.3);
    armed.read.planned(next.frames);
    let reserved = match admitting(&next, false) {
        Some(x) => match admit(&next, p, x, (true, read, armed.read.flow)) {
            Some((frames, r)) => {
                armed.read.grant(frames, (asked(&next, read.2), read.3));
                next.frames = frames;
                r
            }
            None => {
                x.blocked();
                return;
            }
        },
        None => Default::default(),
    };
    // Track the granted write range before programming it, including on partial failure.
    armed.fund(reserved);
    let next = armed.track(next, stamp);
    // only with the switch: the STOP's defer (`compressed_ahead`) never comes on without it
    let compressed = flow_on() && raw_newest(next, p);
    if let Err(e) = oos_hal::dho::seq::prearm(state, next, p, bar, c2h, clock, |_| {}) {
        disarm(armed, state, bar, c2h, clock);
        super::report(out, format!("prearm: {}", e));
    } else {
        armed.compressed = compressed;
    }
}

/// Batch settings for a configured acquisition: frames per batch (at most ~4 MB per read, the frame ring, 1000 /
/// ratio) and, for records above 1 M points, what of the record is read for the screen:
/// - the screen holds most of the record: the whole record through the FPGA compression to ~`LIVE_READ` points;
/// - the screen is a small part of it (a fixed depth at a short time base, at the full rate): the screen window with a
///   margin, every sample. Compressed, 10 M at 100 ns/div left about 80 min/max points for the screen.
pub fn batch_plan(s: &Settings, p: &hz::Params) -> Settings {
    let mut b = s.clone();
    if p.memsel > 1_000_000 {
        match screen_window(s, p) {
            Some(w) => b.window = Some(w),
            None => b.compress = p.memsel.div_ceil(LIVE_READ),
        }
    }
    // the live compression's crop (`acq.play_window`, on by default): the screen and its margins, not the record
    b.window = b.window.or_else(|| super::settings::play_window(&b, p));
    let fb = oos_hal::dho::seq::frame_bytes(&b, p).max(1);
    // hardware average: one frame is read whatever the batch holds, so the read size does not limit it
    let by_size =
        if matches!(s.mode, oos_hal::dho::acq::Mode::Average { .. }) { u32::MAX } else { (4_000_000 / fb) as u32 };
    b.frames = by_size.min(p.max_frames).min(1000 / p.ratio.max(1)).max(1);
    // the frames a long batch leaves out unseen (issue #5) are not played and read (`seq::unread_lead`,
    // `acq.read_lead`, off until a unit run verified it); not with the mask or zone unit, whose frames the FPGA judges
    // as it plays them, and only with `acq.frame0 = drop`: the frames a batch records are known only after its fill, so
    // a batch planned over the bound of ADR 0118 can still be one whose frames 0 and 1 are checked
    b.lead_unread = read_lead_on() && frame0_drop() && steady_most() == 0 && s.hwmask.is_none() && s.hwzone.is_none();
    // SINGLE shows the first frame after the press: one frame per batch. A full batch recorded up to 248 more triggers
    // at 1 us/div (`acquired`, unit 2026-11-13) and waited up to 25 ms longer for the ring before the read
    if s.single {
        b.frames = 1;
    }
    // the zone trigger: the ring gets one qualified frame per arm on the unit (round 3: 29 frames/s, the 25 ms wait
    // for more frames per batch), so a batch is `zone_batch` frames (docs/fork/hwzone.md "Rate")
    if s.hwzone.is_some() {
        b.frames = b.frames.min(zone_batch());
    }
    b
}

/// Longest wait for further frames of a batch after its first one (`seq::acquire_batch_on`): the ring fills while
/// the loop draws frames of the last batch. An unheld fill ends sooner where no further frame can complete in what is
/// left of it (`seq::Fill::can_come`: 1 ms/div, 100 kpts, two records of 16 ms).
#[cfg(any(target_os = "linux", test))]
pub(super) const FILL_MS: u64 = 25;

/// The wait for further frames of a batch after its first one: `FILL_MS`, or none when one record lasts `FILL_MS` or
/// longer, as no further frame can be complete within the wait. From 2 ms/div at 100 kpts (records of 40 ms and more)
/// the wait was dead time of every record: 8.7 records a second at 5 ms/div and 13 at 2 ms/div, where the records
/// themselves allow 12.5 and 25 (unit 2026-11-27, two channels, XY and YT alike). The fork yottabytesolutions/oos
/// (fumingcaps, release v0.2.2) shortens this wait at slow time bases the same way.
#[cfg(any(target_os = "linux", test))]
pub(super) fn fill_wait_ms(p: &hz::Params) -> u64 {
    if record_ns(p) >= FILL_MS * 1_000_000 {
        0
    } else {
        FILL_MS
    }
}

/// Shortest fill planned against a slot (`planned_fill`): a batch whose source is due sooner (the first of a view, one
/// after a step the cadence lost) still reads a few records rather than its first alone.
#[cfg(any(target_os = "linux", test))]
pub(super) const FILL_MIN_US: u64 = 4_000;

/// Held reads under new settings after which `ReadCost::split` decides once whether the lock stays on for them: some
/// quarter of a second, the smoothed measures settled.
#[cfg(any(target_os = "linux", test))]
pub(super) const SETTLE: u32 = 8;

/// Records a held read takes on the mean, in sixteenths, below which one batch a step is too few for even pictures
/// (`ReadCost::split`): under four, a picture's records vary by a quarter or more with the trigger whatever the lock.
/// The DHO924S (2026-12-09, `f6d54bbd3`): 1 ch 1 ms/div at 100 k (1 or 2 a step) 9 % fewer records a second than main
/// locked; the gate view (1 kHz, 500 us/div, 100 k: some three a step) 7.8 % of its steps late against main's 0.2 %.
#[cfg(any(target_os = "linux", test))]
const FEW_16: u64 = 64;

/// The least time of each window of the lock's trial (`ReadCost::split`, `Trial`), in us: some sixteen steps, as many
/// reads locked, a few hundred records at the slowest view it is run for.
#[cfg(any(target_os = "linux", test))]
pub(super) const TRIAL_US: u64 = 500_000;

/// Reads at the start of each window of the lock's trial that are not counted: batches admitted before the switch
/// (one armed ahead, one in the workers' hands) still run the way before it.
#[cfg(any(target_os = "linux", test))]
const TRIAL_LEAD: u32 = 2;

/// The longest time between two reads of the lock's trial (us) that counts: a STOP, a pause of the trigger or a
/// reconfiguration in between would count as reads that brought nothing, so the window starts again after it. Some six
/// steps, above the longest read a view of the trial takes either way.
#[cfg(any(target_os = "linux", test))]
const TRIAL_GAP_US: u64 = 200_000;

/// How long the free run goes on after its window's records are counted before its late pictures are (us): a batch read
/// at the window's end is drawn and merged, or makes its step late, in the steps after its read (the held step, the
/// drawing), and the screen counts that step only then (`stages::Pictures`, the frame loop). Some three steps.
#[cfg(any(target_os = "linux", test))]
const TRIAL_DRAIN_US: u64 = 100_000;

/// The share of the free run's records a second the lock must read to stay on after its trial (`ReadCost::split`):
/// the 3 % agreed for the lock per view (the release check of 2026-12-10).
#[cfg(any(target_os = "linux", test))]
const LOCK_KEEPS: (u64, u64) = (97, 100);

/// How long after a trial that keeps the lock on its rate a second trial starts (`Trial::Again`), in us: the lock
/// stays only where the second keeps it too (#1216). A trial whose free window shows late pictures keeps the lock for
/// good, as before (4 ch 10 us/div on the DHO924S: all 16 trials of 2026-12-17). One pair of half-second windows, taken
/// right after the settings' first reads, can tip a near tie: on the DHO924S (2026-12-17, the dense four-channel route
/// after #1213) 6 of 40 visits to the 4 ch 1 us/div views and 2 ch 1 us/div kept the lock with a trial of 0.98 to 1.03
/// (locked against free), where the other 34 read 0.84 to 0.97, and then read 3,956 to 4,765 records a second locked
/// where most free visits of the same views read 5,000 to 5,300. Their free windows had read 4,579 to 4,799, and in
/// three of them the locked rate fell 13 to 16 % under the one their trial measured. 1 ch 1 us/div, which keeps the
/// lock on its rate, read 1.00 to 1.02 in each of its 16 trials, so no threshold on one pair tells it from those six;
/// it passes a second trial as the first. A second trial makes such a keep less likely, not impossible: with another
/// logged trial of the same visit's view standing in for it, 2 of the 6 stay kept. Two seconds: past the first second
/// of the new settings; by the windows' lengths (not timed) the second trial decides some 4.5 to 5 s after the
/// settings' first reads, ahead of a bench's measurement (`tools/device-bench.py` settles 6 s).
#[cfg(any(target_os = "linux", test))]
pub(super) const TRIAL_AGAIN_US: u64 = 2_000_000;

/// The most late pictures (`stages::Picture::Late`: a step kept while the workers held a batch not yet drawn) of the
/// screen's steps the free run may show in its window to win the trial (`ReadCost::trial_read`): 2 % of them, the
/// gate's limit, but at least one. 2 % is less than one below fifty steps, so a window of half a second (some seventeen
/// steps) allows exactly one late picture; the 2 % applies only to a longer window (slow reads, a faster screen). Main
/// before the lock showed 0.8 to 1 % at 4 ch 1 us/div: one in a window now and then, two rarely. 4 ch 10 us/div on the
/// DHO924S (2026-12-10, the first head of this rule) went free at 752 records a second against 670 locked, with 33.9 %
/// of its pictures late against none locked.
#[cfg(any(target_os = "linux", test))]
const LATE_MOST: (u64, u64) = (2, 100);

/// One window of the lock's trial: its reads and when the last one was taken, and from the `TRIAL_LEAD`-th on the
/// time, the records the screen was given and the screen's pictures then.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Window {
    reads: u32,
    last_us: u64,
    from_us: u64,
    records: u64,
    pictures: (u64, u64),
}

#[cfg(any(target_os = "linux", test))]
impl Window {
    /// A batch of `records` given to the screen at `now_us`, the screen's pictures `pictures` then: once the window
    /// spans `TRIAL_US` and `SETTLE` counted batches, its records a second (thousandths), else None. After a gap of
    /// more than `TRIAL_GAP_US` since the batch before it starts again.
    fn add(&mut self, now_us: u64, records: u32, pictures: (u64, u64)) -> Option<u64> {
        if self.reads > 0 && now_us.saturating_sub(self.last_us) > TRIAL_GAP_US {
            *self = Window::default();
        }
        (self.reads, self.last_us) = (self.reads + 1, now_us);
        if self.reads <= TRIAL_LEAD {
            (self.from_us, self.pictures) = (now_us, pictures);
            return None;
        }
        self.records += records as u64;
        let us = now_us.saturating_sub(self.from_us);
        (us >= TRIAL_US && self.reads >= TRIAL_LEAD + SETTLE).then(|| self.records * 1_000_000_000 / us)
    }
}

/// Whether the screen's late pictures from `from` to `to` (`stages::Pictures::late_of`: late, every step) are within
/// `LATE_MOST` of its steps: at most the larger of one and 2 % of them.
#[cfg(any(target_os = "linux", test))]
fn on_time(from: (u64, u64), to: (u64, u64)) -> bool {
    let (late, steps) = (to.0.saturating_sub(from.0), to.1.saturating_sub(from.1));
    late <= (steps * LATE_MOST.0 / LATE_MOST.1).max(1)
}

/// The lock's trial under the settings measured last (`ReadCost::split`): none, a window locked, then a window with the
/// lock off (after the locked one's records a second, thousandths), then the free run going on until `TRIAL_DRAIN_US`
/// after that window (both rates, the screen's pictures at the free window's start, and the time); after a first trial
/// that kept the lock on its rate, the lock on until its second trial starts (`TRIAL_AGAIN_US`, the time).
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Trial {
    #[default]
    None,
    Again(u64),
    Locked(Window),
    Free(Window, u64),
    Drain {
        locked: u64,
        free: u64,
        from: (u64, u64),
        until_us: u64,
    },
}

/// The most bytes a locked batch arms (`lifted`), for each of the board's read-out buffers (`decode::POOL`): three
/// reads of `bus::MAX_READ`, read one after the other as for one large frame. With the time-bounded fill the records a
/// batch holds follow the trigger rate up to what the step's time leaves (`ReadCost::frames`), not the 4 MB of one
/// read: those bound 1 ch 1 us/div to some 140 records a step (4,541 a second on the DHO924S, 2026-12-09) where its
/// read and ring fit some 210 in the step (main reads 6,763 a second in batches of 140, about 1.5 a step). 1 ch
/// 1 us/div (28 kB a record) may arm some 440, more than a step holds.
#[cfg(any(target_os = "linux", test))]
const LOCKED_BYTES: usize = 3 * oos_hal::dho::bus::MAX_READ;

/// Longest fill planned against a slot (`planned_fill`), unless a screen step is longer: two of the rule's waits,
/// more than a step at 25 Hz and up, so a batch armed early waits for its step's slot instead of reading early. A
/// longer step (a panel below some 60 Hz) raises it to the step, so a batch aimed a step ahead takes at least that
/// step, and the aim (`Ledger::step_for`, one step a batch) does not run ahead of the steps.
#[cfg(any(target_os = "linux", test))]
pub(super) const SLOT_MAX_US: u64 = 2 * FILL_MS * 1000;

/// The fill of a batch of the record `p`, planned when its first record is there, `now_us` (ADR 0088 decision 1;
/// draw-pipeline plan, step 3d, the locked cadence; #998). Where its admission froze a target, `due_us` is the time its
/// source is due, on the same clock: taken from the workers' deadline once, when the acquisition is called, so that a
/// late first record shortens the fill instead of moving the read. The fill then ends the planned read (`read`:
/// `ReadCost::plan`, a fixed time and one a record) before that, at the batch's slot, and holds to it when the ring is
/// full sooner, so the batch reads at the same place in every step and holds the records of one step's time (at least
/// `FILL_MIN_US`, a `per_step`-th of it where a step takes that many batches (`ReadCost::split`); the slot at most
/// `SLOT_MAX_US`, or the step `step_us` where that is longer, after the first record). The read of the records in the
/// ring is taken off as they come (`seq::Fill::end_us`): a read as long as its records (live compression, where the
/// FPGA plays every sample) does not take a fill planned with the read of a smaller batch past the slot. Without a
/// target (no admission, no published step clock), or where one record lasts as long as the rule's wait (`fill_wait_ms`
/// is 0), the rule as before: 25 ms, or none, not held; the rule's fill still ends where no further record can complete
/// in it (`seq::Fill::can_come`, in the loop of `seq::acquire_batch_planned`).
#[cfg(any(target_os = "linux", test))]
pub(super) fn planned_fill(
    p: &hz::Params,
    due_us: Option<u64>,
    now_us: u64,
    read: (u64, u64),
    (step_us, per_step): (u64, u32),
) -> seq::Fill {
    let rule = fill_wait_ms(p) * 1000;
    let (fixed_us, frame_ns) = read;
    match due_us {
        Some(due) if rule > 0 => {
            let (least, most) = (FILL_MIN_US / per_step.max(1) as u64, slot_most_us(step_us));
            let left = due.saturating_sub(now_us).saturating_sub(fixed_us);
            seq::Fill { wait_us: left.clamp(least, most), hold: true, frame_ns, least_us: least, full_us: 0 }
        }
        _ => seq::Fill { wait_us: rule, hold: false, frame_ns: 0, least_us: 0, full_us: 0 },
    }
}

/// The longest held fill after the first record in a step of `step_us` (`planned_fill`).
#[cfg(any(target_os = "linux", test))]
fn slot_most_us(step_us: u64) -> u64 {
    SLOT_MAX_US.max(step_us)
}

/// One batch's fill against its slot (`planned_fill`): the source's deadline on the acquisition thread's clock, taken
/// once when the acquisition is called, the read planned then, the batches its step takes, and a planned fill with its
/// first record's time, after whose end the rest of the call is the read (`read_done`); when the ring began to fill
/// (the prearm, else the call), when it held every frame armed (`seen`) and when the fill was last looked at. The fill
/// ends at its slot whatever the ring holds then (the fork's time-bounded fill): the records follow the trigger rate.
/// With `acq.flow` and one batch a step (`flow`) it is not held: a ring that holds every frame armed ends it at once.
#[cfg(any(target_os = "linux", test))]
pub(super) struct Slot {
    due_us: Option<u64>,
    read: (u64, u64),
    step: (u64, u32),
    flow: bool,
    held: std::cell::Cell<Option<(u64, seq::Fill)>>,
    ring_from: u64,
    full_us: std::cell::Cell<Option<u64>>,
    past: std::cell::Cell<u64>,
    looked_us: std::cell::Cell<Option<u64>>,
}

#[cfg(any(target_os = "linux", test))]
impl Slot {
    /// The slot of the batch `armed` with the settings `stamp`, its acquisition called at `now_us`, armed at
    /// `armed_at` (ahead; None: armed by this call).
    pub(super) fn new(armed: &Armed, stamp: u64, now_us: u64, armed_at: Option<u64>) -> Slot {
        let due_us = armed.source_left_ns().map(|left| (now_us + left / 1000).saturating_sub(held_ns() / 1000));
        let step = (crate::pacing::period_ns() / 1000, armed.read.per_step);
        let (read, ring_from) = (armed.read.plan(stamp), armed_at.unwrap_or(now_us));
        let flow = armed.read.flow;
        let (held, full_us, past, looked_us) = Default::default();
        Slot { due_us, read, step, flow, held, ring_from, full_us, past, looked_us }
    }

    /// A slot as `new` makes it for a batch due at `due_us`, read by the plan `read`, in steps of `step_us`, its ring
    /// from `ring_from`, read back to back (`flow`) or not (tests).
    #[cfg(test)]
    pub(super) fn of(due_us: u64, read: (u64, u64), step_us: u64, ring_from: u64, flow: bool) -> Slot {
        let (held, full_us, past, looked_us) = Default::default();
        Slot { due_us: Some(due_us), read, step: (step_us, 1), flow, held, ring_from, full_us, past, looked_us }
    }

    /// The fill of a batch of the record `p`, its first record there at `now_us`.
    pub(super) fn fill(&self, p: &hz::Params, now_us: u64) -> seq::Fill {
        let mut f = planned_fill(p, self.due_us, now_us, self.read, self.step);
        self.held.set(f.hold.then_some((now_us, f)));
        f.hold &= !self.flow;
        f
    }

    /// A look at the ring in a planned fill, `left_us` of it left: once it holds `count` of the `armed` frames, the
    /// time; at the slot with fewer, one more look past it; and the time of the look while the slot is ahead.
    fn seen(&self, left_us: u64, count: u32, armed: u32) {
        let Some((first, f)) = self.held.get() else { return };
        let at = (first + f.end_us(count)).saturating_sub(left_us) + self.past_us();
        if self.full_us.get().is_none() && count >= armed {
            self.full_us.set(Some(at));
        }
        if left_us == 0 && count < armed {
            self.past.set(self.past.get() + 1);
        }
        if left_us > 0 {
            self.looked_us.set(Some(at));
        }
    }

    /// How long the planned fill that began with its first record at `first` went on: a held one to its end and past
    /// it (`seen`); one not held (`flow`) until the ring held every frame armed, seen a look after the last one before
    /// (none: it held them when the fill began).
    fn fill_us(&self, first: u64, f: seq::Fill, count: u32) -> u64 {
        match self.flow {
            false => f.end_us(count) + self.past_us(),
            true => self.looked_us.get().map_or(0, |at| at + seq::Fill::LOOK_US - first).min(f.end_us(count)),
        }
    }

    /// How long the fill went on past its slot (`seen`).
    fn past_us(&self) -> u64 {
        self.past.get() * seq::Fill::LOOK_US
    }

    /// The batch of `count` records was read by `now_us`: after a held fill, its read is measured into `read`, the time
    /// from the read before to this fill's start (`ReadCost::frames`), and the way of its records (`ReadCost::ring`):
    /// from the read before to the ring's start, and the ring's fill to full (or to the fill's end). The times from the
    /// read before only where it was of the same settings and at most a step before (`ReadCost::since_read`), the
    /// ring's only where it filled within a step: a STOP, a pause of the trigger or new settings in between would set
    /// them to the gap.
    pub(super) fn read_done(&self, read: &mut ReadCost, stamp: u64, now_us: u64, count: u32) {
        if let Some((first, f)) = self.held.get() {
            let (step_us, fill_us) = (self.step.0.max(1), self.fill_us(first, f, count));
            let (end, late_us) = (first + fill_us, self.due_us.map_or(0, |due| now_us.saturating_sub(due)));
            let (prep_us, arm_us) =
                (read.since_read(stamp, first, step_us), read.since_read(stamp, self.ring_from, step_us));
            let ring_us = self.full_us.get().unwrap_or(end).saturating_sub(self.ring_from);
            super::cadence_log::note(now_us, || super::cadence_log::Held {
                stamp,
                records: count,
                fill_us,
                read_us: now_us.saturating_sub(end),
                // the slot's own plan, the one its fill was planned with (`ReadCost::plan` may have moved on since)
                planned_us: ReadCost::read_us(self.read, count),
                left_us: self.due_us.map_or(0, |due| due.saturating_sub(now_us)),
                late_us,
                prep_us,
                arm_us,
                off: read.lock_off(),
            });
            read.took(stamp, now_us.saturating_sub(end), count, fill_us);
            read.prep(prep_us, late_us);
            read.ring(arm_us.filter(|_| ring_us <= step_us), ring_us * 1000 / count.max(1) as u64);
        }
        read.read_end(stamp, now_us);
    }
}

/// The idle work of a held fill (`seq::acquire_batch_planned`, given the time left of the fill and the frames in the
/// ring, whose fill to the `armed` frames `slot` notes): this thread draws frames of the batch before for the workers
/// `pipe` where one fits the time left (`helps`), and hands them on as soon as none fits, so the read keeps its slot
/// and the batch before is not held open through it (#998). Not in a fill that is not held (`acq.flow`): its read
/// comes as soon as the ring is full.
#[cfg(any(target_os = "linux", test))]
pub(super) fn help_in_fill<'a>(
    pipe: Option<&'a dyn crate::board::pipe::Workers>,
    helper: &'a mut crate::board::pipe::Helper,
    (slot, armed): (&'a Slot, u32),
) -> impl FnMut(u64, u32) -> bool + 'a {
    let frame_ns = pipe.and_then(|x| x.frame_ns());
    move |left_us, count| match (slot.seen(left_us, count, armed), pipe).1 {
        Some(x) if !slot.flow && helps(left_us, frame_ns) => x.help(helper),
        Some(x) => {
            x.help_done(helper);
            false
        }
        None => false,
    }
}

/// Whether the acquisition thread draws a frame for the workers (`Workers::help`) with `left_us` of a held fill left,
/// a frame costing them `frame_ns` (on their cores; this thread's is not slower): only where it ends before the fill
/// does, with a look at the ring (200 us) to spare, so that the read keeps its slot (#998). Never without a cost.
#[cfg(any(target_os = "linux", test))]
pub(super) fn helps(left_us: u64, frame_ns: Option<u64>) -> bool {
    frame_ns.is_some_and(|f| left_us >= f / 1000 + 200)
}

/// The read of a batch, from the end of its fill to the end of its read-out, as measured on batches of the same
/// settings, a record's share of it (ns): smoothed by a quarter a batch with the mean deviation, planned as the mean
/// and twice the deviation for each record read. A read is as long as its records: raw, their bytes over the C2H
/// stream; compressed, the FPGA's play of every sample (docs/fork/compress.md), which a 70 k record at 5 us/div makes
/// longer than a step from some hundred records on (#998, the unit's Dots Auto). Cold (none measured yet under these
/// settings) `COLD_US` a batch. Measured on held fills only (`planned_fill`), whose end the board knows.
#[derive(Default)]
pub(super) struct ReadCost {
    stamp: u64,
    mean_ns: u64,
    dev_ns: u64,
    /// the held fills and their reads, smoothed by a quarter a batch (us): the time the thread has in a step for a
    /// batch, in which it draws for the workers what the read leaves (`ask`)
    fill_us: u64,
    /// when the last read ended (us) and its settings, and the time from it to the next fill's start, smoothed by a
    /// quarter a batch (us: the intake, the funding, the arm and the first record; `frames`)
    done_us: u64,
    done_stamp: u64,
    prep_us: u64,
    /// how far the last read ended past its slot (us), which the next batch makes up (`frames`)
    late_us: u64,
    /// from the last read to the next ring's start (us: the prearm, or the intake and the funding before a fresh
    /// arm) and the ring's fill a record (ns), smoothed by a quarter a batch (`ring`, `frames`)
    arm_us: u64,
    ring_ns: u64,
    /// the batches a step (`split`; 0: the lock off, 1: one), and the records the workers grant a step as far as
    /// known (`grant`; 0: nothing granted yet, `u32::MAX`: every record asked)
    pub(super) per_step: u32,
    drawn: u32,
    /// whether the batches are read back to back (`split`, `acq.flow`), and the records the plan of the last batch
    /// allowed (`planned`; 0: none yet)
    pub(super) flow: bool,
    cap: u32,
    /// the held reads measured under these settings and their records, smoothed by a quarter a read (sixteenths), and
    /// whether the lock is off for them (`split`; None: not decided yet)
    reads: u32,
    records_16: u64,
    pub(super) off: Option<bool>,
    /// the generation of the workers' view the grant was measured under (`view`)
    gen: Option<u64>,
    /// the lock's trial under these settings (`split`, counted by `trial_read`), and the rates (records a second
    /// locked and free, thousandths) of a first trial that kept the lock (`TRIAL_AGAIN_US`; None: no such trial yet)
    #[cfg(any(target_os = "linux", test))]
    pub(super) trial: Trial,
    #[cfg(any(target_os = "linux", test))]
    kept: Option<(u64, u64)>,
}

impl ReadCost {
    /// The planned read of a batch before anything is measured under new settings. A batch of a few MB reads for
    /// longer (775 kB took 8.6 ms, docs/protocols/acquisition-start.md): its source is late by the difference until
    /// it is measured, after the first held fill.
    pub(super) const COLD_US: u64 = 2_000;

    /// The read planned under the settings `stamp` (`planned_fill`): a fixed time (us) and one a record (ns).
    pub(super) fn plan(&self, stamp: u64) -> (u64, u64) {
        match (self.stamp == stamp, self.mean_ns) {
            (true, m @ 1..) => (0, m + 2 * self.dev_ns),
            _ => (Self::COLD_US, 0),
        }
    }

    /// The read planned for `frames` records under the settings `stamp` (us).
    pub(super) fn planned_us(&self, stamp: u64, frames: u32) -> u64 {
        Self::read_us(self.plan(stamp), frames)
    }

    /// The read of `frames` records by the plan `(fixed us, ns a record)` of `plan` (us).
    pub(super) fn read_us((fixed_us, frame_ns): (u64, u64), frames: u32) -> u64 {
        fixed_us + (frames as u64 * frame_ns).div_ceil(1000)
    }

    /// A read of `frames` records of the settings `stamp` took `us`, after a held fill of `fill_us`.
    pub(super) fn took(&mut self, stamp: u64, us: u64, frames: u32, fill_us: u64) {
        let ns = (us * 1000 / frames.max(1) as u64).max(1);
        if self.stamp != stamp || self.mean_ns == 0 {
            #[cfg(any(target_os = "linux", test))]
            if let Some(line) = self.left_undecided() {
                eprintln!("oos-ui hw: {}", line);
            }
            let (done_us, done_stamp, records_16, gen) = (self.done_us, self.done_stamp, frames as u64 * 16, self.gen);
            let fill_us = fill_us + us;
            *self =
                ReadCost { stamp, mean_ns: ns, fill_us, done_us, done_stamp, records_16, gen, ..Default::default() };
            return;
        }
        self.records_16 = (3 * self.records_16 + frames as u64 * 16) / 4;
        let d = ns.abs_diff(self.mean_ns);
        self.mean_ns = ((3 * self.mean_ns + ns) / 4).max(1);
        self.dev_ns = (3 * self.dev_ns + d) / 4;
        self.fill_us = (3 * self.fill_us + fill_us + us) / 4;
    }

    /// The time from a read to the next fill's start under the settings it was measured for, and how far the read
    /// after it ended past its slot (`Slot::read_done`).
    pub(super) fn prep(&mut self, prep_us: Option<u64>, late_us: u64) {
        self.late_us = late_us;
        if let Some(us) = prep_us {
            self.reads = self.reads.saturating_add(1);
            self.prep_us = if self.prep_us == 0 { us.max(1) } else { ((3 * self.prep_us + us) / 4).max(1) };
        }
    }

    /// The time from the last read, of the settings `stamp`, to `at_us`, where that read was of the same settings and
    /// ended at most `step_us` before (`Slot::read_done`): a sample of the way between two batches, not of a STOP, a
    /// pause of the trigger or a change of settings. One across such a gap set the way for up to a second, and the
    /// batches fell to their legal minimum (`frames` 1: a host probe after a 10 s STOP, review of #1022).
    pub(super) fn since_read(&self, stamp: u64, at_us: u64, step_us: u64) -> Option<u64> {
        let after = (self.done_us > 0 && self.done_stamp == stamp).then(|| at_us.saturating_sub(self.done_us));
        after.filter(|&us| us <= step_us)
    }

    /// A read of the settings `stamp` ended at `now_us` (`Slot::read_done`, held or not).
    pub(super) fn read_end(&mut self, stamp: u64, now_us: u64) {
        (self.done_us, self.done_stamp) = (now_us, stamp);
    }

    /// A batch of the settings `stamp` gave the screen `records` at `now_us` (`batch::BatchRun::take`, after the
    /// intake's checks), the screen's late pictures and steps so far `pictures` (`stages::Pictures::late_of`): counted
    /// in the lock's trial while one runs under these settings (`split`). The free run wins where it reads more than
    /// `LOCK_KEEPS` allows and its late pictures, counted until `TRIAL_DRAIN_US` after its window, stay within
    /// `LATE_MOST`. Where it reads too few for that and its pictures are on time, the lock runs on and the trial is
    /// run once more `TRIAL_AGAIN_US` later: the lock stays only where the second keeps it too.
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn trial_read(&mut self, stamp: u64, now_us: u64, (records, pictures): (u32, (u64, u64))) {
        if self.stamp != stamp {
            return;
        }
        self.trial = match self.trial {
            Trial::Locked(mut w) => match w.add(now_us, records, pictures) {
                Some(locked) => Trial::Free(Window::default(), locked),
                None => Trial::Locked(w),
            },
            Trial::Free(mut w, locked) => match w.add(now_us, records, pictures) {
                Some(free) => Trial::Drain { locked, free, from: w.pictures, until_us: now_us + TRIAL_DRAIN_US },
                None => Trial::Free(w, locked),
            },
            Trial::Again(at_us) if now_us >= at_us => Trial::Locked(Window::default()),
            Trial::Drain { locked, free, from, until_us } if now_us >= until_us => {
                let in_time = on_time(from, pictures);
                let off = locked * LOCK_KEEPS.1 < free * LOCK_KEEPS.0 && in_time;
                let (l, f) = (locked / 1000, free / 1000);
                let late = if in_time { "" } else { ", its pictures late" };
                let rates = format!("{} records a second locked, {} free{}", l, f, late);
                match (off, self.kept) {
                    // the first trial kept the lock on its rate, its free window on time: a second one decides
                    // (`TRIAL_AGAIN_US`); a free run with late pictures keeps it for good, as a second trial would
                    (false, None) if in_time => {
                        eprintln!("oos-ui hw: the locked cadence stays on until its second trial ({}; #998)", rates);
                        self.kept = Some((locked, free));
                        Trial::Again(now_us + TRIAL_AGAIN_US)
                    }
                    (_, kept) => {
                        let what = if off { "off" } else { "on" };
                        let first = kept.map_or(String::new(), |(l, f)| {
                            format!("; the first trial {} locked, {} free", l / 1000, f / 1000)
                        });
                        eprintln!(
                            "oos-ui hw: the locked cadence is {} for these settings ({}{}; #998)",
                            what, rates, first
                        );
                        self.off = Some(off);
                        Trial::None
                    }
                }
            }
            t => t,
        };
    }

    /// The final line of a lock kept by its first trial whose settings ended before its second trial decided: while
    /// it waited for that trial (`Trial::Again`, `TRIAL_AGAIN_US`) or while it ran. Every settings that reached a first
    /// choice log one (`took`, new settings); None where there is none to log (no first keep, or decided).
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn left_undecided(&self) -> Option<String> {
        let (Some((l, f)), None) = (self.kept, self.off) else {
            return None;
        };
        let when = match self.trial {
            Trial::Again(_) => "before",
            _ => "during",
        };
        Some(format!(
            "the locked cadence is on for these settings ({} records a second locked, {} free, left {} its second \
             trial; #998)",
            l / 1000,
            f / 1000,
            when
        ))
    }

    /// Whether the lock is off, for the per-second line of the held reads (`cadence_log`): `off`, and on while a lock
    /// kept by its first trial waits for the second (`Trial::Again`), not still to be decided.
    pub(super) fn lock_off(&self) -> Option<bool> {
        #[cfg(any(target_os = "linux", test))]
        if matches!(self.trial, Trial::Again(_)) {
            return Some(false);
        }
        self.off
    }

    /// The time from a read to the next ring's start (`arm_us`, None: no read before) and the ring's fill a record
    /// (`ring_ns`) under the settings measured last (`Slot::read_done`, after `took`).
    pub(super) fn ring(&mut self, arm_us: Option<u64>, ring_ns: u64) {
        if let Some(us) = arm_us {
            self.arm_us = if self.ring_ns == 0 { us } else { (3 * self.arm_us + us) / 4 };
            self.ring_ns = if self.ring_ns == 0 { ring_ns.max(1) } else { ((3 * self.ring_ns + ring_ns) / 4).max(1) };
        }
    }

    /// The most records a batch of the settings `stamp` may arm in a step of `step_us` (#998, the locked cadence, the
    /// fork's time-bounded fill): those whose way, the ring's fill and their read (at the mean, `took`) fit the step
    /// after the way from the read before to the ring's start (`ring`; before the ring is measured, the time to the
    /// fill's start, `prep`, and the read alone) and as much as the last read ended past its slot. A ceiling only: the
    /// fill ends at its slot (`planned_fill`, `seq::Fill::end_us`), so the records a batch holds follow the trigger
    /// rate, and the ceiling binds only where the triggers outrun it, the ring then full before the slot and its fill
    /// measured short, which raises it. Unbounded cold. A ceiling of the read alone in the step less the time to the
    /// fill and the least fill, and the 4 MB of one read before it (`lifted`), held 1 ch 1 us/div to 149 records a step
    /// in Dots and 159 in Auto on the DHO924S (`2cd768705`) where main reads 182 and 208.
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn frames(&self, stamp: u64, step_us: u64) -> u32 {
        self.frames_in(stamp, step_us, self.flow)
    }

    /// `frames`, read back to back (`flow`, `acq.flow`) or held to the slot.
    #[cfg(any(target_os = "linux", test))]
    fn frames_in(&self, stamp: u64, step_us: u64, flow: bool) -> u32 {
        if self.stamp != stamp || self.mean_ns == 0 || self.prep_us == 0 || step_us == 0 {
            return u32::MAX;
        }
        let (way_us, record_ns) = match self.ring_ns {
            0 => (self.prep_us, self.mean_ns),
            ring => (self.arm_us, self.mean_ns + ring),
        };
        let room_us = match flow {
            false => step_us,
            true => step_us * FLOW_ROOM.0 / FLOW_ROOM.1,
        };
        let room_us = room_us.saturating_sub(way_us + self.late_us);
        (room_us * 1000 / record_ns).clamp(1, u32::MAX as u64) as u32
    }

    /// The source time an aimed admission under the settings `stamp` is told (`ask`, `held_source`), in us: the read of
    /// one record (`planned_us`), the least batch; with `acq.flow` (`flow`), once the ring is measured, the fill and
    /// the read of the `most` records the batch may arm (`frames`), as it is read as soon as its ring is full, and
    /// `FLOW_MARGIN` of the step of `step_us`: the step its admission aims it at is then the one its own read makes
    /// with room for a later call (the raw read of the newest frame decoded before it, some 5 ms at 4 ch 10 us/div).
    #[cfg(any(target_os = "linux", test))]
    fn source_us(&self, stamp: u64, most: u32, step_us: u64) -> u64 {
        match self.flow && self.stamp == stamp && self.ring_ns > 0 && most < u32::MAX {
            true => {
                let batch_us = (most as u64 * (self.plan(stamp).1 + self.ring_ns)).div_ceil(1000);
                batch_us + step_us * FLOW_MARGIN.0 / FLOW_MARGIN.1
            }
            false => self.planned_us(stamp, 1),
        }
    }

    /// The batches a step of `step_us` under the settings `stamp` and the most records each may arm (#998, the locked
    /// cadence): one batch a step (the fork's), at most `frames`, its count set by its fill's time (`planned_fill`).
    /// K batches a step of a count fixed for the settings (`f6d54bbd3` to `2cd768705`) kept every picture the same
    /// but read 18 to 24 % fewer records a second than main at 1 ch 1 us/div on the DHO924S; the owner chose parity
    /// with the fork's rates (2026-12-09).
    ///
    /// The lock off (K 0, the batch not aimed at a step: `admit` gives no source, the fill the rule's, no hold),
    /// decided once for the settings after `SETTLE` held reads, where the lock costs records without evening the
    /// pictures out: its batches hold fewer than four records on the mean (`FEW_16`; decided without the way and the
    /// ring, which a slow view rarely measures within a step), or the workers' grant bounds the batch and its read
    /// takes less than a quarter of the step (1 ch 5 ns/div: 9 % fewer locked; the lock holds the read idle most of
    /// the step). Every other view decides by its rate (`Trial`): a window of `TRIAL_US` locked, then one with the
    /// lock off, each counting the records the intake gives the screen from its `TRIAL_LEAD`-th batch on
    /// (`trial_read`); the lock
    /// stays where it reads at least `LOCK_KEEPS` of the free run's records a second, or where the free run shows
    /// more late pictures than `LATE_MOST` (the screen's count); kept on the rate alone, in a second trial
    /// `TRIAL_AGAIN_US` after it too (`Trial::Again`; the lock on in between). Where a step's batch is bound
    /// by the workers' grant, the frame ring or 1000 per ratio below what the free run reads back to back in a step,
    /// one batch a step held to its slot costs records: on 2026-12-10, against main before the lock, 1 ch 200 ns/div
    /// -42 % and 4 ch 1 us/div -16 % on a DHO804, 1 ch 1 us/div Dots On -17 % and 4 ch 1 us/div Auto -17 % on the
    /// DHO924S, while 1 ch 1 us/div Auto, compressed, read 15 % more locked. Once off, no held read measures the
    /// settings again, so the decision does not flap; new settings decide anew: the decision holds for its settings
    /// only (`off_for`), and theirs are cold until a held read measures them. A new view of the workers (zoom,
    /// mapping, measurements; `view`) under the same settings keeps it, either way.
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn split(&mut self, stamp: u64, step_us: u64) -> (u32, u32) {
        let ours = self.stamp == stamp && self.mean_ns > 0 && self.prep_us > 0 && step_us > 0;
        let measured = ours && self.ring_ns > 0 && self.drawn > 0;
        let few = self.records_16 < FEW_16;
        if ours && self.reads >= SETTLE && self.off.is_none() && self.trial == Trial::None {
            let drawn = self.drawn as u64;
            let workers = measured && self.drawn != u32::MAX && drawn <= self.frames(stamp, step_us) as u64;
            let short = drawn.saturating_mul(self.plan(stamp).1) / 1000 < step_us / 4;
            if few || workers && short {
                self.off = Some(true);
                let why =
                    if few { "its batches hold under four records" } else { "the workers bound it, its read is short" };
                eprintln!("oos-ui hw: the locked cadence is off for these settings ({}; #998)", why);
            } else {
                // the rest is decided by what each way reads (`trial_read`): a window locked, then one free
                self.trial = Trial::Locked(Window::default());
            }
        }
        if self.off_for(stamp) || self.stamp == stamp && matches!(self.trial, Trial::Free(..) | Trial::Drain { .. }) {
            (self.per_step, self.flow) = (0, false);
            return (0, u32::MAX);
        }
        // back to back only where the read bounds a batch: where the workers' grant bounds it, a step's drawing
        // already takes the step, and more batches a step would make it late; where its plan does (the frame ring, a
        // short record), batches back to back are shorter than a step and their way comes several times a step (1 ch
        // 5 ns/div and 50 ns/div on the DHO924S, 2026-12-11: 9 and 5.5 % fewer records a second)
        let room = self.frames_in(stamp, step_us, true);
        let granted = self.drawn > 0 && (self.drawn == u32::MAX || self.drawn > room);
        (self.per_step, self.flow) = (1, flows(1) && granted && self.cap >= room);
        (1, self.frames(stamp, step_us))
    }

    /// The records the plan of a batch allows (`lifted`: the frame ring, 1000 per ratio, `LOCKED_BYTES`), for `split`.
    pub(super) fn planned(&mut self, frames: u32) {
        self.cap = frames;
    }

    /// The rates of a first trial that kept the lock on its rate (`kept`), for a test of new settings.
    #[cfg(test)]
    pub(super) fn kept_once(&self) -> Option<(u64, u64)> {
        self.kept
    }

    /// The settings of the last read (`read_end`), for a test that measures the reads of a run.
    #[cfg(test)]
    pub(super) fn last_stamp(&self) -> u64 {
        self.done_stamp
    }

    /// Whether the lock is off for the settings `stamp` (`split`): decided for the settings measured last only. Other
    /// settings decide anew: once off, no batch is aimed, no held read measures them (`took`), and an `off` not tied to
    /// its settings left every view after the first one off unlocked until oos-ui restarted (1 ch 1 us/div after
    /// 1 ch 5 ns/div on the DHO924S, 2026-12-09: main's one or two batches a step).
    #[cfg(any(target_os = "linux", test))]
    fn off_for(&self, stamp: u64) -> bool {
        self.stamp == stamp && self.off == Some(true)
    }

    /// The workers granted `frames` of `asked` to one of `per_step` batches a step (`ask`): what they draw a step as
    /// far as known (`split`'s choice; `drawn`, a grant of every record asked not lowering it).
    pub(super) fn grant(&mut self, frames: u32, (asked, per_step): (u32, u32)) {
        let a_step = frames.saturating_mul(per_step.max(1));
        self.drawn = match (frames >= asked, self.drawn) {
            (false, _) => a_step,
            (true, 0) => u32::MAX,
            (true, d) => d.max(a_step),
        };
    }

    /// The generation of the workers' view (`Workers::view_gen`) before an admission: where it moved on, what they
    /// were granted is measured anew (`grant`), as measurements, the zoom or another mapping change their cost
    /// without new settings. Whether the lock is off (`split`, `off_for`) is not decided anew: that decision holds
    /// for the settings (their stamp), whatever the workers' view; with the lock off no held read measures the
    /// settings again (`took`), so a decision anew for a view would rest on the measures that made it.
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn view(&mut self, gen: Option<u64>) {
        if gen != self.gen {
            (self.gen, self.drawn) = (gen, 0);
        }
    }

    /// What an admission under the settings `stamp` is told (`admit`): the read of one record (us, `planned_us`); how
    /// long the thread has for a batch's fill and read in a step of `step_us` (us, as the held fills and their reads
    /// took, at most the step; 0 cold), less twice the least fill (`FILL_MIN_US`): a grant the workers raise by the
    /// thread's drawing reads for so long that the fill keeps its least with as much to spare, or a fill at its least
    /// would move the read past the slot; the most records the batch may arm and the batches a step (`split`).
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn ask(&mut self, stamp: u64, step_us: u64) -> (u64, u64, u32, u32) {
        let fill_us = match self.stamp == stamp {
            true => self.fill_us.min(step_us).saturating_sub(2 * FILL_MIN_US),
            false => 0,
        };
        let (per_step, most) = self.split(stamp, step_us);
        (self.source_us(stamp, most, step_us), fill_us, most, per_step)
    }
}

/// How long one record of `p` lasts (ns): all its points at its sample rate, not only the screen's (a fixed depth can
/// hold far more).
#[cfg(any(target_os = "linux", test))]
pub(super) fn record_ns(p: &hz::Params) -> u64 {
    (p.memsel as f64 * 1e9 / p.rate.max(1) as f64) as u64
}

/// Steps a locked batch's picture is shown after the step its read is aimed at (#998): `admit` plans its source that
/// much longer, so the workers aim it that many steps later, and the board reads it that much before the source's
/// deadline (`Slot::new`), at the slot it had without. A read or a drawing late by less than a step then still makes
/// its picture, for one step (30.8 ms) more latency. In a model of the DHO924S's reference view with the read's and the
/// drawing's scatter fitted to the unit (2026-12-09, `f6d54bbd3`, cad8, main), every fixed count a step not late in 1 %
/// of the steps was 6 to 8 % lower without it, and none at 1 ch 1 us/div within 7 % of main's records a second.
#[cfg(any(target_os = "linux", test))]
pub(super) const HELD_STEPS: u64 = 1;

/// `HELD_STEPS` of the published step (ns).
#[cfg(any(target_os = "linux", test))]
pub(super) fn held_ns() -> u64 {
    HELD_STEPS * crate::pacing::period_ns()
}

/// The board's plan of the source of a batch of the record `p` (`pipe::Source`): one record's duration and the read
/// planned for it (`ReadCost::planned_us` of one record, in us): the least batch, so that the step a batch is meant
/// for is the earliest its first record and read can make, and its fill takes what the slot leaves (`planned_fill`).
/// A read of the last batch's records would aim a read longer than a step two steps ahead, and the batch, filled to
/// that slot, would read longer again (#998, Dots Auto on the unit: 13.8 batches a second).
#[cfg(any(target_os = "linux", test))]
pub(super) fn source(p: &hz::Params, read_us: u64) -> crate::board::pipe::Source {
    crate::board::pipe::Source { record_ns: record_ns(p), read_ns: read_us * 1000 }
}

/// The source an aimed batch's admission is told (`admit`): `source` planned `HELD_STEPS` longer, so that the workers
/// aim it that much later and its slot (`Slot::new`) stays where it was.
#[cfg(any(target_os = "linux", test))]
pub(super) fn held_source(p: &hz::Params, read_us: u64) -> crate::board::pipe::Source {
    let s = source(p, read_us);
    crate::board::pipe::Source { read_ns: s.read_ns + held_ns(), ..s }
}

/// Frames a batch arms with the deposit workers' grant (`pipe::Workers::admit`, ADR 0081): a batch planned with up to
/// `FRAME0_CHECK_MAX_FRAMES` (slow time bases, SINGLE) as planned, a longer one at most `grant` but not that short, so
/// the rules for frames 0 and 1 of a short batch stay with the slow time bases.
#[cfg(any(target_os = "linux", test))]
pub(super) fn admitted(planned: u32, grant: u32) -> u32 {
    planned.min(grant.max(FRAME0_CHECK_MAX_FRAMES as u32 + 1))
}

/// The workers that admit batch `b` before it is armed: every batch they take (more than one frame, not in hardware
/// average, while they take batches), a short one too: a batch they take goes to them whole, never to the screen's
/// queue (draw-pipeline plan, step 3c), and its funding keeps the buffer to swap in for it. A short batch keeps its
/// planned count (`admitted`). Asked for a fresh arm and again just before prearm (ADR 0081).
#[cfg(any(target_os = "linux", test))]
pub(super) fn admitting(b: &Settings, average: bool) -> Option<&'static dyn crate::board::pipe::Workers> {
    crate::board::pipe::workers().filter(|x| b.frames > 1 && !average && x.accepting())
}

/// One admission by `x` of a long batch `b` (its planned frames uncapped) of the configured record `p`, armed
/// `ahead` or fresh (`Workers::admit`), with the plan of its source (`source`, its read planned at `read_us`) and the
/// bytes of one of its records: the
/// frames it arms (`admitted`) and the reservation it keeps through its read; None when they decline it, and it is
/// not armed on their account (ADR 0088 decision 2). A fresh arm of a record the board arms none ahead for (`in_place`)
/// asks in the place of one armed ahead (`Ask::in_place`).
#[cfg(any(target_os = "linux", test))]
pub(super) fn admit(
    b: &Settings,
    p: &hz::Params,
    x: &dyn crate::board::pipe::Workers,
    (ahead, (read_us, help_us, most, per_step), flow): (bool, (u64, u64, u32, u32), bool),
) -> Option<(u32, crate::board::pipe::Reservation)> {
    let floor = FRAME0_CHECK_MAX_FRAMES as u32 + 1;
    let aimed = aims(per_step, p);
    let (source, bytes) = (aimed.then(|| held_source(p, read_us)), seq::frame_bytes(b, p) as u64);
    let in_place = !ahead && in_place(b, p);
    let (pool, help_ns, cap) = (super::decode::POOL, help_us * 1000, asked(b, most));
    let shares = aimed && flow && per_step == 1;
    let per_step = per_step.max(1);
    let ask = crate::board::pipe::Ask { cap, floor, pool, ahead, in_place, source, bytes, help_ns, per_step, shares };
    let (granted, r) = x.admit(ask)?;
    Some((admitted(cap, granted), r))
}

/// Whether a batch of the record `p` is aimed at a step (its admission given a source, `admit`): not with K 0, the lock
/// off for these settings (`ReadCost::split`), nor for records of `FILL_MS` or more, whose fill is the rule's, never
/// held, so their read is never measured for a slot.
#[cfg(any(target_os = "linux", test))]
pub(super) fn aims(per_step: u32, p: &hz::Params) -> bool {
    per_step > 0 && fill_wait_ms(p) > 0
}

/// The records an admission of batch `b` asks for (`admit`), at most `most` (`ReadCost::ask`) but not below the legal
/// minimum.
#[cfg(any(target_os = "linux", test))]
fn asked(b: &Settings, most: u32) -> u32 {
    b.frames.min(most.max(FRAME0_CHECK_MAX_FRAMES as u32 + 1))
}

/// The records a locked batch of `b` (planned by `batch_plan`) may arm (#998, the locked cadence, the fork's
/// time-bounded fill): the frame ring, the bound of 1000 per ratio and `LOCKED_BYTES`, where the 4 MB of one read is
/// what bounds the plan. Unlocked, a batch of 4 MB reads in less than a step and the next one follows at once; locked,
/// a step takes one batch at its slot, and its fill's time sets its records (`planned_fill`), within the step's
/// (`ReadCost::frames`) and the workers' grant. The read is split into reads of `bus::MAX_READ` as for one large
/// frame. The plan as it is for SINGLE, the zone trigger and the hardware average, for a short batch (deep records, at
/// most `FRAME0_CHECK_MAX_FRAMES` a read: the rules for its frames 0 and 1 stay, `admitted`), and wherever another
/// bound is the plan's.
#[cfg(any(target_os = "linux", test))]
pub(super) fn lifted(b: &Settings, p: &hz::Params) -> u32 {
    let short = FRAME0_CHECK_MAX_FRAMES as u32;
    match read_bounds(b, p) {
        Some((by_size, most)) if by_size < most && b.frames == by_size && by_size > short => most,
        _ => b.frames,
    }
}

/// The records of one 4 MB read of `b` and the most a locked batch may arm (the frame ring, 1000 per ratio,
/// `LOCKED_BYTES`); None for SINGLE, the zone trigger and the hardware average, whose plan another bound sets
/// (`lifted`).
#[cfg(any(target_os = "linux", test))]
fn read_bounds(b: &Settings, p: &hz::Params) -> Option<(u32, u32)> {
    let average = matches!(b.mode, oos_hal::dho::acq::Mode::Average { .. });
    if b.single || b.hwzone.is_some() || average {
        return None;
    }
    let fb = oos_hal::dho::seq::frame_bytes(b, p).max(1);
    let most = p.max_frames.min(1000 / p.ratio.max(1)).min((LOCKED_BYTES / fb) as u32);
    Some(((4_000_000 / fb) as u32, most.max(1)))
}

/// A batch `b` whose admission aims it at a step (`aims`, of the batches a step `per_step` the admission was told)
/// asks for what a locked batch may arm (`lifted`), not the 4 MB plan: its fill's time sets its records.
#[cfg(any(target_os = "linux", test))]
fn lift(b: &mut Settings, p: &hz::Params, per_step: u32) {
    if aims(per_step, p) {
        b.frames = lifted(b, p);
    }
}

/// Whether a fresh arm of batch `b` of the record `p` stands in the place of one armed ahead: arming ahead is off, or
/// the batch's record is not kept for a read again at STOP once a batch is armed ahead (live compression's raw newest,
/// a screen window of a deep record, `prearm_keeps_replay`), so every batch of it is armed fresh after the one before
/// was fed (draw-pipeline plan, step 3c: the fresh arm's backlog rule under live compression). The deep measurements'
/// raw window, which keeps a prearm off only while it is wanted, is not counted here.
#[cfg(any(target_os = "linux", test))]
pub(super) fn in_place(b: &Settings, p: &hz::Params) -> bool {
    !prearm_on() || !prearm_keeps_replay(b, p, None)
}

/// The wait before the read of `b` until the workers `x` fund it: a batch armed `ahead` its reservation from the
/// prearm, a fresh arm a new admission of the configured record `p` (`admit`, as `prearm` does: with the LA and an
/// analog channel shown its rate is half the nominal one, `la::prep`). While they hold the buffers the next batch
/// needs (one to read into, one to swap in) or, before a fresh arm, have a step's worth still to claim, the thread
/// draws with them (`helper`) instead of reading a batch that would be dropped. Funded fresh: `b` takes their count,
/// and `armed` their reservation. False when the wait ended unfunded (`changed`, or its bound: counted blocked):
/// nothing is read, and a batch armed ahead stays armed for the next pass.
#[cfg(any(target_os = "linux", test))]
pub(super) fn fund<C: oos_hal::dho::boot::Clock>(
    clock: &mut C,
    helper: &mut crate::board::pipe::Helper,
    armed: &mut Armed,
    (x, b, p, ahead, stamp): (&dyn crate::board::pipe::Workers, &mut Settings, &hz::Params, bool, u64),
    changed: impl Fn() -> bool,
) -> bool {
    let mut funded = None;
    armed.read.view(x.view_gen());
    let read = armed.read.ask(stamp, crate::pacing::period_ns() / 1000);
    let flow = armed.read.flow;
    if !ahead {
        lift(b, p, read.3);
        armed.read.planned(b.frames);
    }
    let free = || match ahead {
        true => armed.reserved.fund(),
        false => {
            funded = admit(b, p, x, (false, read, flow));
            funded.is_some()
        }
    };
    if !wait_for_workers(clock, free, || x.help(helper), &changed) {
        if !changed() {
            x.blocked();
        }
        x.help_done(helper);
        return false;
    }
    // what the thread drew meanwhile is handed on before the read: the batch it belongs to is not held open through
    // this one's fill and read (#998)
    x.help_done(helper);
    if let Some((frames, reserved)) = funded {
        armed.read.grant(frames, (asked(b, read.2), read.3));
        b.frames = frames;
        armed.fund(reserved);
    }
    true
}

/// Longest wait for the deposit workers before a batch is armed (`wait_for_workers`): a stuck worker must not hold the
/// acquisition thread. The pass then reads nothing, counted blocked, and the next one asks again.
#[cfg(any(target_os = "linux", test))]
pub(super) const ADMIT_WAIT_US: u64 = 200_000;

/// Waits before a batch is armed until the deposit workers can take it without its being dropped (`free`: they admit
/// it), drawing frames for them meanwhile (`help`, as while the ring fills) and looking at `changed` (new settings,
/// STOP) between. False when the wait ended without `free` (changed, or after `ADMIT_WAIT_US`).
#[cfg(any(target_os = "linux", test))]
pub(super) fn wait_for_workers<C: oos_hal::dho::boot::Clock>(
    clock: &mut C,
    mut free: impl FnMut() -> bool,
    mut help: impl FnMut() -> bool,
    changed: impl Fn() -> bool,
) -> bool {
    let t0 = clock.now_us();
    while !free() {
        if changed() || clock.now_us().saturating_sub(t0) >= ADMIT_WAIT_US {
            return false;
        }
        if !help() {
            clock.sleep_us(250);
        }
    }
    true
}

/// Whether the read-out of a long batch starts after the frames left out unseen (`seq::unread_lead`): off unless
/// `acq.read_lead = on` in system.conf (or OOS_READ_LEAD=1). A play of several frames of a live batch from a frame
/// other than 0 is not yet verified on a unit (a stored frame read again and the frames of a segmented record are), so
/// it is opt-in (ADR 0010) until the unit run it needs; docs/protocols/acquisition-start.md, "Frames 0 and 1 of a
/// batch".
pub(super) fn read_lead_on() -> bool {
    READ_LEAD_ON.get()
}

static READ_LEAD_ON: crate::board::policy::Switch = crate::board::policy::Switch::new(|| READ_LEAD.get());

pub(super) const READ_LEAD: crate::sysconf::Flag =
    crate::sysconf::Flag { key: "acq.read_lead", env: Some("OOS_READ_LEAD"), on: "on" };

/// Sets `read_lead_on` for the calling thread (tests).
#[cfg(test)]
pub(super) fn force_read_lead(on: Option<bool>) {
    READ_LEAD_ON.force(on);
}

/// Longest record whose first batch after a change of settings is left out (`read_with` in `spawn`), in seconds.
pub(super) const FIRST_LEFT_MAX_S: f64 = 0.05;

/// Whether frame 0 of a batch of several frames is left out (issue #5): on unless `acq.frame0 = keep` in
/// system.conf. In a small batch it is kept when its edge is at the trigger point (`frame0_left_out`), and in a long
/// one whose settings stand up to `steady_most` frames (`judged_as`).
pub(super) fn frame0_drop() -> bool {
    static K: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *K.get_or_init(|| !FRAME0_KEEP.get())
}

pub(super) const FRAME0_KEEP: crate::sysconf::Flag = crate::sysconf::Flag { key: "acq.frame0", env: None, on: "keep" };

/// The most frames of a batch whose frames 0 and 1 get the edge checks of a short batch once its settings stand
/// (`judged_as`, `steady_size`) instead of being left out unseen (ADR 0118): `STEADY_MOST` by default, every batch with
/// `acq.frame0 = steady` (the opt-in of #1120), none with `acq.frame0 = drop`. The fork yottabytesolutions/oos
/// (release v0.2.2) checks them in every batch. Verified on the unit (DHO924S, 2026-12-10):
/// docs/protocols/acquisition-start.md, "Frames 0 and 1 of a batch".
pub(super) fn steady_most() -> usize {
    if FRAME0_DROP_ON.get() {
        0
    } else if FRAME0_ALL_ON.get() {
        usize::MAX
    } else {
        STEADY_MOST
    }
}

/// Whether a batch of `avail` frames is short enough for the checks once its settings stand (`steady_most`).
#[cfg(any(target_os = "linux", test))]
pub(super) fn steady_size(avail: usize) -> bool {
    avail <= steady_most()
}

/// The most frames of a batch the checks of ADR 0118 keep frames 0 and 1 of by default. Up to this size the two are at
/// least 1.6 % of a batch, and the views that gained on the DHO924S (2026-12-10) read batches of some 13 (1 ch
/// 100 us/div, +14 %), 24 (4 ch 10 us/div, +8 %), 69 (1 ch 10 us/div, +3 %) and 110 (4 ch 1 us/div, +1 to 3 %); above
/// it (1 ch 5 and 50 ns/div, 2 ch 1 us/div: some 265) they are under 1 % of a batch, and the sessions there scattered
/// +-10 % with no gain to be had, so those batches keep the rule of issue #5, read as before.
pub(super) const STEADY_MOST: usize = 128;

static FRAME0_DROP_ON: crate::board::policy::Switch = crate::board::policy::Switch::new(|| FRAME0_DROP.get());
static FRAME0_ALL_ON: crate::board::policy::Switch = crate::board::policy::Switch::new(|| FRAME0_STEADY.get());

/// The way back to the rule of issue #5 for every long batch whatever its settings (`steady_most` 0).
pub(super) const FRAME0_DROP: crate::sysconf::Flag = crate::sysconf::Flag { key: "acq.frame0", env: None, on: "drop" };

/// The checks for every batch size (`steady_most` without a bound), the opt-in of #1120.
pub(super) const FRAME0_STEADY: crate::sysconf::Flag =
    crate::sysconf::Flag { key: "acq.frame0", env: None, on: "steady" };

/// Sets `steady_most` for the calling thread (tests): Some(true) as `acq.frame0 = steady`, Some(false) as
/// `acq.frame0 = drop`, None the files' (by default `STEADY_MOST`).
#[cfg(test)]
pub(super) fn force_frame0_steady(on: Option<bool>) {
    FRAME0_DROP_ON.force(on.map(|on| !on));
    FRAME0_ALL_ON.force(on);
}

/// The size by which the rules of issue #5 and #220 judge a batch of `avail` frames (`frame0_check_wanted`,
/// `frame0_left_out`, `frame1_left_out_unseen`): its own, or at most `FRAME0_CHECK_MAX_FRAMES` where its settings
/// stand (`steady`, `steady_size`: the batch before was read whole with the same settings and stamp, and
/// its trigger is one the edge check judges), so that frames 0 and 1 are kept when their edges are at the trigger
/// point and left out when not, as in a short batch.
#[cfg(any(target_os = "linux", test))]
pub(super) fn judged_as(avail: usize, steady: bool) -> usize {
    if steady {
        avail.min(FRAME0_CHECK_MAX_FRAMES)
    } else {
        avail
    }
}

#[cfg(any(target_os = "linux", test))]
/// Largest batch whose frame 0 is checked at the trigger point instead of left out unseen (issue #220). Frame 0 is the
/// frame the FPGA held across the read-out and the arm (issue #5): usually a good trigger from just before the arm,
/// now and then joined with older memory. At slow time bases a batch holds few frames (1 ms/div, 100 kpts: the held
/// one and one more in the 25 ms wait), so leaving frame 0 out halved the records in the picture (unit 2026-11-18:
/// 18 of 37 a second with 1 channel). Up to this size frame 0 is a quarter of the batch or more; a longer batch keeps
/// the rule of #5 as it was verified on the unit (batches of 26 to 32 frames at 10 us/div).
pub(super) const FRAME0_CHECK_MAX_FRAMES: usize = 4;

/// Whether frame 0 of a batch of `avail` frames is worth the edge check (one more decode): the rule of #5 is on
/// (`drop`), the batch holds several frames and at most `FRAME0_CHECK_MAX_FRAMES`, and the frame read is short enough
/// for the decode (`points` per channel at most `FRAME1_CHECK_MAX`, `read_points`).
#[cfg(any(target_os = "linux", test))]
pub(super) fn frame0_check_wanted(avail: usize, drop: bool, points: u32) -> bool {
    drop && (2..=FRAME0_CHECK_MAX_FRAMES).contains(&avail) && points <= FRAME1_CHECK_MAX
}

/// The points per channel a frame of batch `b` holds as read, the decode's cost: the record's, divided by the factor
/// of the FPGA compression (a 1 M record of the live compression at 1 ms/div, k 156, is 6.4 k points).
#[cfg(any(target_os = "linux", test))]
pub(super) fn read_points(b: &Settings, p: &hz::Params) -> u32 {
    p.memsel / seq::compress_k(b, p)
}

/// Whether frame 0 of a batch of `avail` frames is left out: never with the rule of #5 off (`drop` false) or in a
/// batch of one (its only frame; the first batch after a change of settings has a rule of its own); in a batch of up
/// to `FRAME0_CHECK_MAX_FRAMES` frames only when the edge check (`edge` of frame 0, None when not checked) does not put
/// its edge at the trigger point; always in a longer batch. A trigger the check cannot judge leaves frame 0 out, as
/// before.
#[cfg(any(target_os = "linux", test))]
pub(super) fn frame0_left_out(avail: usize, drop: bool, edge: Option<Edge>) -> bool {
    drop && avail > 1 && !(avail <= FRAME0_CHECK_MAX_FRAMES && edge == Some(Edge::At))
}

/// Whether frame 1 of a batch of `avail` frames is left out without its edge check: with the rule of #5 on (`drop`)
/// in a batch longer than `FRAME0_CHECK_MAX_FRAMES`. Its edge can be at the trigger point while its pre-trigger part
/// still holds older memory, a full-swing step before the trigger the edge check does not see (unit 2026-11-19: 1
/// kpts, 10 us/div, batches of 26 to 32 frames, stray steps at -38 us within a minute of infinite persistence; two
/// reporters counted none in 4,000 and 134,174 batches without frame 1). It costs one frame of a long batch; a short
/// batch (slow time bases, issue #220) keeps the edge check.
#[cfg(any(target_os = "linux", test))]
pub(super) fn frame1_left_out_unseen(avail: usize, drop: bool) -> bool {
    drop && avail > FRAME0_CHECK_MAX_FRAMES
}

/// What the edge check of a frame found (`edge_check`).
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edge {
    /// a trigger type, source or coupling the check cannot judge, or a frame too short for it
    Unchecked,
    /// a crossing of the level in the trigger's direction near the trigger point
    At,
    /// none: the frame is not the trigger it claims to be
    Off,
}

#[cfg(any(target_os = "linux", test))]
/// Samples around the trigger point in which frame 1's edge must lie (`frame1_off_trigger`); the hardware puts it
/// within a few samples (unit 2026-11-16: +6.5 at 6.25 MSa/s).
const FRAME1_SPAN: usize = 32;

#[cfg(any(target_os = "linux", test))]
/// Largest record whose frame 1 the batch path decodes for `frame1_off_trigger` (and frame 0 of a small batch for
/// `frame0_left_out`): one more decode per batch, cheap for the short records batches are made of; a longer record is
/// searched for its edge by the fast path anyway.
pub(super) const FRAME1_CHECK_MAX: u32 = 100_000;

/// Counts a frame 1 left out and logs the count at 1, 2, 4, 8, ...: one count for those the edge check found off the
/// trigger point (`frame1_off_trigger`), one for those of a long batch left out unseen (`frame1_left_out_unseen`).
#[cfg(any(target_os = "linux", test))]
pub(super) fn frame1_left_out(unseen: bool) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    let n = N[unseen as usize].fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        let what = if unseen { "of a long batch, unseen" } else { "of a batch without its edge at the trigger point" };
        eprintln!("oos-ui hw: frame 1 {}, left out (issue #5): {} so far", what, n);
    }
}

#[cfg(any(target_os = "linux", test))]
/// Issue #5, the rest: frame 1 of a batch (the first trigger after the arm) is now and then joined with older memory.
/// On the unit (2026-11-16, generator 1 kHz square on CH1, 1 kpts, 10 us/div, edge trigger) 27 of about 12,700
/// batches had no edge of the trigger slope near the trigger point in frame 1 (61 of 13,500 with the trigger point
/// moved right), and no other frame ever. True when `f` is such a frame: an edge trigger on a channel with DC or HF
/// reject coupling and no rising (falling, either) crossing of the level within `FRAME1_SPAN` samples of `pre`. Other
/// trigger types cannot be checked this way and keep their frame 1.
pub(super) fn frame1_off_trigger(f: &Frame, s: &Settings) -> bool {
    edge_check(f, s) == Edge::Off
}

#[cfg(any(target_os = "linux", test))]
/// The check of `frame1_off_trigger`: whether `f` has a crossing of the level in the trigger's direction within
/// `FRAME1_SPAN` samples of `pre`, for an edge trigger on a channel with DC or HF reject coupling. A frame of min/max
/// pairs (`Frame::envelope`, the live compression) is checked on its points: a crossing in the trigger's direction
/// between two samples always shows as one between two points (the point before stays on the old side, the pair that
/// holds the edge reaches over the level), so a record at the trigger point is never left out; a pair that holds an
/// edge of the other direction can show one too, so the check passes a little more than on raw samples. The window is
/// `FRAME1_SPAN` samples wide for pairs too (`FRAME1_SPAN / k + 2` points, k samples a point). Left
/// unchecked, frame 0 of every batch of two at 1 ms/div was left out (unit 2026-12-08, 1 ch 100 kpts k 15: 23 of 45
/// records a second against 46 of 46 raw).
pub(super) fn edge_check(f: &Frame, s: &Settings) -> Edge {
    use oos_hal::dho::tpu::{Coupling, Slope};
    if !matches!(s.trigger, oos_hal::dho::seq::Trig::Edge)
        || !(1..=4).contains(&s.trig_src)
        || !matches!(s.trig_couple, Coupling::Dc | Coupling::HfReject)
    {
        return Edge::Unchecked;
    }
    let tc = (s.trig_src - 1) as usize;
    let v = &f.ch[tc];
    if v.len() < 2 * FRAME1_SPAN || f.pre >= v.len() {
        return Edge::Unchecked;
    }
    // a fifth of a division: an edge the trigger took crosses it, noise on a flat level near the level does not
    let hyst = (0.2 * s.ch[tc].scale) as f32;
    let level = s.level as f32;
    // pairs count in points, k samples each (`dt` is k sample periods of the acquisition): the window stays 32 samples
    // wide, as on raw samples. For pairs `SLOW_EDGE_SPAN` is in points too, so it covers the whole record and
    // `slow_slope` never applies to them; the slow cases still come out `At` through the in-band crossing.
    let k = if f.envelope { (f.dt * f.acq.0).round().max(1.0) as usize } else { 1 };
    let span1 = if f.envelope { FRAME1_SPAN.div_ceil(k) + 2 } else { FRAME1_SPAN };
    let near = |span| {
        oos_dsp::edges::edge_near(v, f.pre, level, hyst, s.slope != Slope::Falling, s.slope == Slope::Either, span)
    };
    if near(span1).is_some() {
        return Edge::At;
    }
    // a slow edge: the comparator does not fire exactly at the level, and a slow slope takes many samples between the
    // two (unit 2026-11-25: a 50 Hz sine 2 Vpp at 0.5 V/div and 1 ms/div fired some 50 mV below the level, which it
    // crossed 100 to 800 samples after the trigger point; every two-frame batch was left out, a fifth of a record a
    // second reached the picture). The crossing counts when the signal stays in the band of the level from the
    // trigger point to it, with room for noise; a frame joined with older memory (issue #5) has a full step there.
    match near(SLOW_EDGE_SPAN) {
        Some(t) => {
            let (a, b) = ((t as usize).min(f.pre), (t as usize + 1).max(f.pre));
            let inside = v[a..=b.min(v.len() - 1)].iter().all(|&x| (x - level).abs() <= SLOW_EDGE_BAND * hyst);
            if inside {
                Edge::At
            } else {
                Edge::Off
            }
        }
        None if slow_slope(v, f.pre, level, SLOW_EDGE_BAND * hyst, s.slope) => Edge::At,
        None => Edge::Off,
    }
}

#[cfg(any(target_os = "linux", test))]
/// A slope slower still than `edge_check`'s slow edge: the signal takes more than `SLOW_EDGE_SPAN` samples to cross the
/// hysteresis band, so no crossing near the trigger point is armed (unit 2026-11-28, #656: a 5 Hz sine 2 Vpp at 0.5
/// V/div, 12.5 MSa/s at 0.5 ms/div and 31.25 MSa/s at 0.2 ms/div, fired 20 mV below the level and took some 40,000 to
/// 100,000 samples to come up from the band's lower edge; in Auto every batch held a frame of the auto timeout and this
/// one, and both were left out). It is at the trigger point when the whole span on both sides stays in the band of the
/// level (`band`) and the signal moves in the trigger's direction: the mean of the span's last quarter past that of its
/// first quarter by a fiftieth of the band. The comparator fired, so the signal is near the level; the crossing itself
/// may lie past the span. A frame of issue #5 has a full step in the span, the other slope moves the other way, and a
/// flat signal does not move.
fn slow_slope(v: &[f32], pre: usize, level: f32, band: f32, slope: oos_hal::dho::tpu::Slope) -> bool {
    use oos_hal::dho::tpu::Slope;
    let n = SLOW_EDGE_SPAN;
    if pre < n || pre + n > v.len() {
        return false;
    }
    let span = &v[pre - n..pre + n];
    if !span.iter().all(|&x| (x - level).abs() <= band) {
        return false;
    }
    let q = n / 2;
    let mean = |w: &[f32]| w.iter().sum::<f32>() / w.len() as f32;
    let rise = mean(&span[2 * n - q..]) - mean(&span[..q]);
    let least = band / 50.0;
    match slope {
        Slope::Rising => rise >= least,
        Slope::Falling => -rise >= least,
        Slope::Either => rise.abs() >= least,
    }
}

#[cfg(any(target_os = "linux", test))]
/// Samples around the trigger point in which the level crossing of a slow edge may lie (`edge_check`), when the signal
/// stays within the band of the level up to the trigger point.
const SLOW_EDGE_SPAN: usize = 16_384;

#[cfg(any(target_os = "linux", test))]
/// The band of a slow edge (`edge_check`), in multiples of the check's hysteresis (a fifth of a division): the offset
/// of the comparator (a tenth of a division on the unit) and the noise on it.
const SLOW_EDGE_BAND: f32 = 1.5;

/// Frames per batch while the zone trigger runs: `zone.batch = <n>` in system.conf, default 1.
pub(super) fn zone_batch() -> u32 {
    static N: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *N.get_or_init(|| zone_batch_from(&crate::sysconf::fork_text()))
}

pub(super) fn zone_batch_from(conf: &str) -> u32 {
    crate::sysconf::value(conf, "zone.batch").and_then(|v| v.parse::<u32>().ok()).unwrap_or(1).clamp(1, 1000)
}

/// The part of a deep record the screen shows, as a read-out window (`Settings::window`: points, first point from the
/// trigger point), when it fits `LIVE_READ` points: the screen and a quarter of a screen on each side (at least 4096
/// points), widened to the trigger point and 4096 points around it for the software trigger (a delay moves the screen
/// away from it).
/// The record is centred on the screen (`hz::prep`: it starts half a record before the delay). None with the LA,
/// which reads its own window of the same record.
fn screen_window(s: &Settings, p: &hz::Params) -> Option<(u32, i64)> {
    if s.la.is_some() || p.rate == 0 {
        return None;
    }
    let d = deep_geometry(s, p, 1);
    let (lo, n) = crate::board::policy::deep::window(d, (d.screen / 4).max(4096), LIVE_READ as i64)?;
    Some((n as u32, lo - p.pre as i64))
}

/// The record of `p` read with the settings `s` as the window geometry sees it (`policy::deep::Deep`), with the
/// trigger point rounded down to the compression's step `k`, as a pair frame of the record holds it.
fn deep_geometry(s: &Settings, p: &hz::Params, k: u32) -> crate::board::policy::deep::Deep {
    let k = k.max(1) as i64;
    crate::board::policy::deep::Deep {
        screen: crate::board::policy::deep::screen(s.tdiv, p.rate as f64),
        memsel: p.memsel as i64,
        pre: p.pre as i64 / k * k,
        k,
        lanes: p.ratio as usize,
    }
}

/// STOP: what of the stored record (parameters `p`, read live with the settings `b`) to read again for a view of
/// `tdiv` per division at `delay`, and where the trigger lies in the frame that read gives (in its points, may be
/// outside it). The view with a quarter screen on each side at every sample when that fits `LIVE_READ` points; else
/// the whole record through the FPGA compression (as the live read of a long record). The record is laid out from
/// the trigger point `p.pre` at `p.rate`, so any part of it can be read, the trigger need not be in the window.
pub fn stop_plan(b: &Settings, p: &hz::Params, tdiv: f64, delay: f64) -> (Settings, f64) {
    let mut r = b.clone();
    (r.frames, r.window, r.compress) = (1, None, 1);
    let rate = p.rate as f64;
    let screen = (tdiv * 10.0 * rate).ceil();
    let margin = (screen / 4.0).max(4096.0);
    let (mem, pre) = (p.memsel as f64, p.pre as f64);
    let centre = pre + delay * rate;
    let lo = ((centre - screen / 2.0 - margin).max(0.0) / 8.0).floor() * 8.0;
    let hi = (centre + screen / 2.0 + margin).min(mem);
    if hi > lo {
        let n = ((hi - lo) / 8.0).ceil() * 8.0;
        if n < LIVE_READ as f64 && lo + n <= mem {
            r.window = Some((n as u32, lo as i64 - p.pre as i64));
            return (r, pre - lo);
        }
    }
    if p.memsel > LIVE_READ && r.play4 {
        r.compress = p.memsel.div_ceil(LIVE_READ);
    }
    let k = r.compress.max(1) as f64;
    (r, pre / k)
}

/// Whether arming ahead (`acq.prearm`) leaves the replay at STOP possible: not for a batch of the live compression,
/// one whose newest frame the deep measurements may read raw (`deep_raw_settings`), or a record the live read takes
/// only part of (`partly_read`), since the next batch would write the ring under it and the views after a STOP could
/// not read it again (issue #47: 50 M at 50 ns/div, zoomed out after the STOP, showed the 7 us of the live window).
/// Prearm gains at short time bases; deep records take most of a batch in the read anyway.
pub(super) fn prearm_keeps_replay(
    b: &Settings,
    p: &hz::Params,
    deep: Option<crate::board::policy::deep::Want>,
) -> bool {
    !raw_newest(b, p) && !partly_read(b) && (deep.is_none() || deep_raw_settings(b, p).is_none())
}

/// Whether a batch of the live compression is armed ahead with `acq.flow` (ADR 0121; `prearm_keeps_replay` leaves it
/// out otherwise): the batch `b` is one of the live compression (`raw_newest`) in the Auto sweep, no raw read of its
/// newest frame is still due after its feed (`raw_due`, `BatchRun::raw_after`), which needs the ring as the batch left
/// it, and the deep measurements read no window of it. A STOP while it is armed ahead reads it before the hold
/// (`Armed::compressed_ahead`), so the record the STOP keeps and its views are read from the ring as without it. Not in
/// the Normal sweep: a batch armed ahead whose trigger does not come would be disarmed by the STOP, and a disarm gives
/// up the ring of the batch before (`Armed::invalidate`), the record the STOP reads raw and its views after it.
pub(super) fn prearm_compressed(
    b: &Settings,
    p: &hz::Params,
    raw_due: bool,
    deep: Option<crate::board::policy::deep::Want>,
) -> bool {
    let deep_ok = deep.is_none() || deep_raw_settings(b, p).is_none();
    flow_on() && b.auto && raw_newest(b, p) && !raw_due && deep_ok
}

/// `acq.flow` (ADR 0121), on by default since it was verified on the unit (ADR 0122, DHO924S, 2026-12-11): where the
/// lock is on and the read bounds a batch (`ReadCost::split`), a batch is read as soon as its ring holds what it armed
/// (its fill not held to the slot), the next one armed right after, batches of the live compression too in the Auto
/// sweep (`prearm_compressed`), and each is aimed at the step its own read makes, two at times at the same step
/// (`Slot`, `ReadCost::frames`, `Ledger::step_shared`). The way back: `acq.flow = off` in system.conf, or `OOS_FLOW=0`.
pub(super) fn flow_on() -> bool {
    FLOW_ON.get()
}

pub(super) static FLOW_ON: crate::board::policy::Switch = crate::board::policy::Switch::unless(&FLOW_OFF);

pub(super) const FLOW_OFF: crate::sysconf::Flag =
    crate::sysconf::Flag { key: "acq.flow", env: Some("OOS_FLOW"), on: "off" };

/// Whether a batch of `per_step` batches a step reads with `acq.flow`: the lock on, one batch a step.
#[cfg(any(target_os = "linux", test))]
pub(super) fn flows(per_step: u32) -> bool {
    per_step == 1 && flow_on()
}

/// The share of a step the way, the fill and the read of a batch may take with `acq.flow` (`ReadCost::frames`): read
/// back to back, batches a little shorter than a step end in every step, so that each step has one to show (a step
/// with none would be late), and the scatter of the read and the way is not lost as the held fill loses it.
#[cfg(any(target_os = "linux", test))]
const FLOW_ROOM: (u64, u64) = (15, 16);

/// The share of a step an admission with `acq.flow` is told more than its batch's fill and read
/// (`ReadCost::source_us`): a read that ends later than planned by less than this still makes the step it is aimed at.
#[cfg(any(target_os = "linux", test))]
const FLOW_MARGIN: (u64, u64) = (1, 4);

/// Sets `flow_on` for the calling thread (tests).
#[cfg(test)]
pub(super) fn force_flow(on: Option<bool>) {
    FLOW_ON.force(on);
}

/// Whether the live read of batch `b` takes only part of its record (`batch_plan`: a screen window, or the record
/// through the FPGA compression): the rest is only in the ring, for the views after a STOP.
pub(super) fn partly_read(b: &Settings) -> bool {
    b.window.is_some() || b.compress > 1
}

/// Looks at the stop condition (every 10 ms of the wait for a batch, `seq::acquire_batch_on`) a STOP lets pass before
/// it cuts that wait: for a record the live read takes only part of, as long as the record takes twice and 50 ms more,
/// so the record being recorded is finished and read, and stays in the ring for the views (issue #47: a STOP cut it,
/// the arm had already written the ring over the record before, and nothing was left but the live window). In the Auto
/// sweep the longer of the auto trigger's times (`scu::auto_times`, at most `AUTO_GRACE_MS`) comes on top: without a
/// trigger the record starts only then, and a STOP that cut that wait left no record to read raw (issue #563). Without
/// a trigger the STOP comes that much later; other records keep the cut at once.
pub(super) fn hold_grace_looks(b: &Settings, p: &hz::Params) -> u32 {
    if !partly_read(b) || p.rate == 0 {
        return 0;
    }
    let record_ms = p.memsel as f64 * 1e3 / p.rate as f64;
    let auto_ms = if b.auto {
        let (t1, t2) = oos_hal::dho::scu::auto_times(seq::tdiv_fs(b.tdiv), seq::time_fs(b.holdoff));
        (t1.max(t2) as f64 / 1e12).min(AUTO_GRACE_MS)
    } else {
        0.0
    };
    ((2.0 * record_ms + 50.0 + auto_ms) / 10.0).ceil() as u32
}

/// The most of the auto trigger's time a STOP waits (ms): a long holdoff must not use up the screen's wait for the
/// final frame (`STOP_FINAL_WAIT`, 3 s).
const AUTO_GRACE_MS: f64 = 1000.0;

/// Whether a STOP cuts the wait for a batch now: at the `grace`-th look at the frame count (`look`, `held` counting
/// them), so a grace of 25 looks ends the wait after 250 ms; a look of the wait for the workers (`wait_for_workers`,
/// every 250 us) does not count against it and cuts only without a grace, or 13 looks would be used up in a few ms and
/// a deep record cut before it is finished (issue #47).
pub(super) fn hold_cuts(grace: u32, held: &std::cell::Cell<u32>, look: bool) -> bool {
    if !look {
        return grace == 0;
    }
    held.set(held.get() + 1);
    held.get() >= grace
}

/// The raw read at STOP (docs/fork/stop-exact.md) of the newest frame of the batch `b` with `count` frames read just
/// before, when that frame was read as pairs and not already raw and nothing was armed ahead (`ahead`: the ring is
/// being written again): the whole frame for the live compression, the screen window for a deep record, whether a
/// measurement wants samples or not: the frame is also what `:WAVeform:MODE RAW` answers after the STOP (issue #563).
pub(super) fn final_replay(
    b: &Settings,
    p: &hz::Params,
    count: u32,
    newest_raw: bool,
    ahead: bool,
) -> Option<Settings> {
    if count == 0 || newest_raw || ahead {
        return None;
    }
    if raw_newest(b, p) {
        return Some(oos_hal::dho::seq::raw_settings(b));
    }
    deep_raw_settings(b, p)
}

/// The raw read of a deep record's screen window for the measurements (deepmeas.rs): the batch `b` read the whole
/// record through the compression (`batch_plan`, above 1 M points), Normal acquisition, no LA; the window of
/// `policy::deep::raw_window`, which `deepmeas::hold` decides by too, from the trigger point as the pair frames hold it
/// (in steps of the compression). Settings for `seq::read_raw_again`.
pub(super) fn deep_raw_settings(b: &Settings, p: &hz::Params) -> Option<Settings> {
    if b.compress < 2
        || b.window.is_some()
        || b.la.is_some()
        || p.rate == 0
        || p.memsel <= crate::board::policy::compress::MAX_DEPTH
        || !matches!(b.mode, oos_hal::dho::acq::Mode::Normal)
    {
        return None;
    }
    let (lo, n) = crate::board::policy::deep::raw_window(deep_geometry(b, p, oos_hal::dho::seq::compress_k(b, p)))?;
    let w = (n as u32, lo - p.pre as i64);
    Some(Settings { window: Some(w), ..oos_hal::dho::seq::raw_settings(b) })
}
