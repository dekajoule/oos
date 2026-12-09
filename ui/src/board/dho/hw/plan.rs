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

static PREARM_ON: crate::board::policy::Switch = crate::board::policy::Switch::new(|| prearm_unless(PREARM_OFF.get()));

/// Arming ahead is on unless `PREARM_OFF` is set: the default of `prearm_on`.
pub(super) fn prearm_unless(off: bool) -> bool {
    !off
}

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
    pub(super) retained: Option<(Settings, hz::Params, u32)>,
    /// the read of the batches of the current settings, as measured (`ReadCost`)
    pub(super) read: ReadCost,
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

    /// A batch of `count` frames of the settings `b`, record `p`, was read: its newest record in the ring for a
    /// STOP's read again (`retained`, when there is one).
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn took(&mut self, b: &Settings, p: &hz::Params, count: u32) {
        if count > 0 {
            self.retained = Some((b.clone(), *p, count - 1));
        }
    }

    /// The armed batch was read: its admission, its source stamped complete, for its feed (`BatchRun::reserved`).
    pub(super) fn consumed(&mut self) -> crate::board::pipe::Reservation {
        self.next = None;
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

    fn invalidate(&mut self) -> bool {
        drop(std::mem::take(&mut self.reserved));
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
    let read = armed.read.ask(stamp, crate::pacing::period_ns() / 1000, (lifted(&next, p), one_read(&next, p)));
    lift(&mut next, p, armed, (stamp, read.3));
    let reserved = match admitting(&next, false) {
        Some(x) => match admit(&next, p, x, (true, read)) {
            Some((frames, r)) => {
                armed.read.grant(frames, (asked(&next, read.2), read.3), r.source_left_ns().is_some());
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
    if let Err(e) = oos_hal::dho::seq::prearm(state, next, p, bar, c2h, clock, |_| {}) {
        disarm(armed, state, bar, c2h, clock);
        super::report(out, format!("prearm: {}", e));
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
    // the live compression's crop (`acq.play_window`, off by default): the screen and its margins, not the record
    b.window = b.window.or_else(|| super::settings::play_window(&b, p));
    let fb = oos_hal::dho::seq::frame_bytes(&b, p).max(1);
    // hardware average: one frame is read whatever the batch holds, so the read size does not limit it
    let by_size =
        if matches!(s.mode, oos_hal::dho::acq::Mode::Average { .. }) { u32::MAX } else { (4_000_000 / fb) as u32 };
    b.frames = by_size.min(p.max_frames).min(1000 / p.ratio.max(1)).max(1);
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
/// the loop draws frames of the last batch.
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

/// The share of each of K batches' K-th of a step kept free of their way and their read (`ReadCost::split`), whose
/// records are cut at the mean read: a thirty-second, some 3 %; the step held for the picture (`HELD_STEPS`) takes the
/// scatter. In a model of the unit (2026-12-09), the mean and twice the deviation of the first eight reads cut 1 ch
/// 1 us/div Auto 8 % lower, 14 % below main.
#[cfg(any(target_os = "linux", test))]
const SPARE: u64 = 32;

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

/// The gain in records a step, in eighths, for which the cut takes K batches a step rather than one
/// (`ReadCost::split`): two batches a step pay the way to the ring and its least fill twice, and on the DHO924S
/// (2026-12-09, `f6d54bbd3`) a choice of two batches against one by a sixteenth left 64 and more steps short of their
/// second batch at the reference view.
#[cfg(any(target_os = "linux", test))]
const K_GAIN_8: u64 = 9;

/// The least share, in hundredths, of an unlocked cadence's records a step (`ReadCost::unlocked`) that a cut of
/// `DENSE` records a step or more keeps (`ReadCost::split`); below it the lock is off for the settings. The owner's
/// rule (2026-12-09): even pictures are worth up to some 7 % fewer records a second, not more. 1 ch 1 us/div Auto
/// locked at 1 x 177 on the DHO924S (`4871476fb`) read 5,639 records a second against main's 6,763.
const KEPT_100: u64 = 93;

/// Records a step from which a cut is weighed against an unlocked cadence (`KEPT_100`): a dense picture, whose records
/// a second are the measure (the bench's rate views: 1 ch and 4 ch at 1 us/div, 1 ch 5 ns/div, some 100 to 450 a
/// step). Below it a picture's records are few enough that one more or less shows (the reference view, 5 us/div, 30
/// and 47 a step on the DHO924S, held to even pictures: SD 0 locked, 6 to 8 % unlocked), and the lock stays at what it
/// costs.
const DENSE: u64 = 64;

/// Reads after the cut over which its reads past their slot are counted (`ReadCost::kept_slot`), about a second, and
/// how many of them (by more than a quarter of the step) lower its records by a sixteenth.
#[cfg(any(target_os = "linux", test))]
pub(super) const CUT_WINDOW: u32 = 32;
#[cfg(any(target_os = "linux", test))]
const CUT_LATE: u32 = 4;

/// Most batches a step takes (`ReadCost::split`): three, each a third of a step of 30.8 ms (10 ms) apart; the
/// workers' bound is the same (`ledger::PER_STEP_MAX`, a test holds them equal: the board does not reach into the
/// drawing's code).
#[cfg(any(target_os = "linux", test))]
pub(super) const PER_STEP_MAX: u32 = 3;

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
/// is 0), the rule as before: 25 ms, or none, not held.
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
/// once when the acquisition is called, the read planned then, the batches its step takes, and a held fill with its
/// first record's time, after whose end the rest of the call is the read (`read_done`); when the ring began to fill
/// (the prearm, else the call) and when it held every frame armed (`seen`). A batch of the settings' cut
/// (`ReadCost::cut`) keeps its count: its fill waits past the slot while the ring holds fewer records than armed
/// (`seq::Fill::full_us`); the looks at the ring past the slot (`past`, `seq::Fill::LOOK_US` each) give its end. Such a
/// read is a sample like every other: left out, the reads measured were those of early triggers only, and in a model
/// of the unit (2026-12-09) the measures of a view whose batches mostly wait never settled.
#[cfg(any(target_os = "linux", test))]
pub(super) struct Slot {
    due_us: Option<u64>,
    read: (u64, u64),
    step: (u64, u32),
    cut: bool,
    held: std::cell::Cell<Option<(u64, seq::Fill)>>,
    ring_from: u64,
    full_us: std::cell::Cell<Option<u64>>,
    past: std::cell::Cell<u64>,
}

#[cfg(any(target_os = "linux", test))]
impl Slot {
    /// The slot of the batch `armed` with the settings `stamp`, its acquisition called at `now_us`, armed at
    /// `armed_at` (ahead; None: armed by this call).
    pub(super) fn new(armed: &Armed, stamp: u64, now_us: u64, armed_at: Option<u64>) -> Slot {
        let due_us = armed.source_left_ns().map(|left| (now_us + left / 1000).saturating_sub(held_ns() / 1000));
        let step = (crate::pacing::period_ns() / 1000, armed.read.per_step);
        let (read, ring_from, cut) = (armed.read.plan(stamp), armed_at.unwrap_or(now_us), armed.read.cut_of(stamp));
        let (held, full_us, past) = Default::default();
        Slot { due_us, read, step, cut: cut.is_some(), held, ring_from, full_us, past }
    }

    /// The fill of a batch of the record `p`, its first record there at `now_us`.
    pub(super) fn fill(&self, p: &hz::Params, now_us: u64) -> seq::Fill {
        let mut f = planned_fill(p, self.due_us, now_us, self.read, self.step);
        if f.hold && self.cut {
            f.full_us = slot_most_us(self.step.0);
        }
        self.held.set(f.hold.then_some((now_us, f)));
        f
    }

    /// A look at the ring in a held fill, `left_us` of it left: once it holds `count` of the `armed` frames, the time;
    /// at the slot with fewer, one more look past it.
    fn seen(&self, left_us: u64, count: u32, armed: u32) {
        if let (Some((first, f)), None, true) = (self.held.get(), self.full_us.get(), count >= armed) {
            self.full_us.set(Some((first + f.end_us(count)).saturating_sub(left_us) + self.past_us()));
        }
        if left_us == 0 && count < armed {
            self.past.set(self.past.get() + 1);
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
            let (step_us, fill_us) = (self.step.0.max(1), f.end_us(count) + self.past_us());
            let (end, late_us) = (first + fill_us, self.due_us.map_or(0, |due| now_us.saturating_sub(due)));
            let (prep_us, arm_us) =
                (read.since_read(stamp, first, step_us), read.since_read(stamp, self.ring_from, step_us));
            let ring_us = self.full_us.get().unwrap_or(end).saturating_sub(self.ring_from);
            read.took(stamp, now_us.saturating_sub(end), count, fill_us);
            read.prep(prep_us, late_us);
            read.ring(arm_us.filter(|_| ring_us <= step_us), ring_us * 1000 / count.max(1) as u64);
            read.kept_slot(stamp, (late_us, count), step_us);
        }
        read.read_end(stamp, now_us);
    }
}

/// The idle work of a held fill (`seq::acquire_batch_planned`, given the time left of the fill and the frames in the
/// ring, whose fill to the `armed` frames `slot` notes): this thread draws frames of the batch before for the workers
/// `pipe` where one fits the time left (`helps`), and hands them on as soon as none fits, so the read keeps its slot
/// and the batch before is not held open through it (#998).
#[cfg(any(target_os = "linux", test))]
pub(super) fn help_in_fill<'a>(
    pipe: Option<&'a dyn crate::board::pipe::Workers>,
    helper: &'a mut crate::board::pipe::Helper,
    (slot, armed): (&'a Slot, u32),
) -> impl FnMut(u64, u32) -> bool + 'a {
    let frame_ns = pipe.and_then(|x| x.frame_ns());
    move |left_us, count| match (slot.seen(left_us, count, armed), pipe).1 {
        Some(x) if helps(left_us, frame_ns) => x.help(helper),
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
    /// arm) and the ring's fill a record (ns), smoothed by a quarter a batch (`ring`, `split`)
    arm_us: u64,
    ring_ns: u64,
    /// the batches a step (`split`; 0 and 1: one), and the records the workers grant a step as far as known
    /// (`grant`; 0: nothing granted yet, `u32::MAX`: every record asked)
    pub(super) per_step: u32,
    drawn: u32,
    /// the records a step the workers granted last where they granted fewer than asked and the grant measured them
    /// (`grant`), the cut's bound; 0: none since a grant of as many or more
    bound: u32,
    /// the records a batch arms unlocked (`one_read`, `ask`) and an unlocked cadence's records a step as estimated
    /// when the settings were cut (`unlocked`; 0: not yet)
    plan: u32,
    free: u64,
    /// the held reads measured under these settings and their records, smoothed by a quarter a read (sixteenths), and
    /// whether the lock is off for them (`split`; None: not decided yet)
    reads: u32,
    records_16: u64,
    pub(super) off: Option<bool>,
    /// the cut for these settings (`split`): K batches a step of R records each, fixed once and only lowered after
    /// (`granted`, `kept_slot`), cut anew for a new view (`view`); None: not cut yet. The reads since the settings were cut (counted to `CUT_WINDOW`),
    /// and those of them past their slot since the cut was last set
    pub(super) cut: Option<(u32, u32)>,
    cut_reads: u32,
    cut_late: u32,
    /// the generation of the workers' view the cut was made under (`view`)
    gen: Option<u64>,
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
        let (fixed_us, frame_ns) = self.plan(stamp);
        fixed_us + (frames as u64 * frame_ns).div_ceil(1000)
    }

    /// A read of `frames` records of the settings `stamp` took `us`, after a held fill of `fill_us`.
    pub(super) fn took(&mut self, stamp: u64, us: u64, frames: u32, fill_us: u64) {
        let ns = (us * 1000 / frames.max(1) as u64).max(1);
        if self.stamp != stamp || self.mean_ns == 0 {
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

    /// The time from a read to the next ring's start (`arm_us`, None: no read before) and the ring's fill a record
    /// (`ring_ns`) under the settings measured last (`Slot::read_done`, after `took`).
    pub(super) fn ring(&mut self, arm_us: Option<u64>, ring_ns: u64) {
        if let Some(us) = arm_us {
            self.arm_us = if self.ring_ns == 0 { us } else { (3 * self.arm_us + us) / 4 };
            self.ring_ns = if self.ring_ns == 0 { ring_ns.max(1) } else { ((3 * self.ring_ns + ring_ns) / 4).max(1) };
        }
    }

    /// The most records a batch of the settings `stamp` may arm in a step of `step_us` (#998, the locked cadence):
    /// those whose read, planned (`plan`: the mean and twice the deviation), fits what is left of the step after the
    /// time from the read before to the fill's start (`prep`), the least fill (`FILL_MIN_US`) and as much as the last
    /// read ended past its slot, so that the next one makes it up at once. Unbounded cold. A batch armed with more
    /// reads past its slot, and each next one later still until a step loses its picture: Dots Auto at the reference
    /// view armed every frame its plan allows and read some 70 records a step for 38 ms, 13 % of its steps late on the
    /// DHO924S (2026-12-09).
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn frames(&self, stamp: u64, step_us: u64) -> u32 {
        self.frames_of(stamp, step_us, 1, self.late_us)
    }

    /// `frames` for one of `k` batches a step, in a `k`-th of it with a `k`-th of the least fill (`planned_fill`), the
    /// last read past its slot by `late_us`.
    #[cfg(any(target_os = "linux", test))]
    fn frames_of(&self, stamp: u64, step_us: u64, k: u64, late_us: u64) -> u32 {
        let read_ns = self.plan(stamp).1;
        if self.stamp != stamp || read_ns == 0 || self.prep_us == 0 || step_us == 0 {
            return u32::MAX;
        }
        let room_us = (step_us / k).saturating_sub(self.prep_us + FILL_MIN_US / k + late_us);
        (room_us * 1000 / read_ns).clamp(1, u32::MAX as u64) as u32
    }

    /// The batches a step of `step_us` under the settings `stamp` and the most records each may arm (#998, the locked
    /// cadence; the owner's choice of 2026-12-09: K equal batches a step, shown together or not at all,
    /// `drawpipe::later`). Until the settings are cut: one batch a step, as `frames`. After `SETTLE` clean reads, with
    /// the way, the ring and a grant measured, the cut, once for the settings (`cut`): for K batches, each a K-th of
    /// the step apart, the records whose read at its mean fits a K-th of the step after the way to the fill and its
    /// least (without the last read's lateness), whose way (`ring`: from the read before to the ring's start, its fill
    /// and the read) fits it, each with a thirty-second to spare (`SPARE`), at most a K-th of what the workers were
    /// measured to grant a step (`grant`: `bound`) and of `cap` (the records a locked batch may arm, `lifted`: not the
    /// 4 MB of one read); one batch, or K where it carries more by an eighth (`K_GAIN_8`). Every picture of the
    /// settings then holds K x R records: R moves only down, by a short grant or by reads past their slot in the first
    /// second (`grant`, `kept_slot`), until a new view of the workers cuts anew (`view`). A count chosen anew for every
    /// batch from the last read's lateness and the smoothed measures, and K with it, gave the DHO924S (2026-12-09, `f6d54bbd3`) pictures of 17 to 53 records at the reference view (SD 8.2 %
    /// on time, Dots Auto 7.1 %), and 64 and more steps left short of their second batch.
    ///
    /// The lock off (K 0, the batch not aimed at a step: `admit` gives no source, the fill the rule's, no hold),
    /// decided once for the settings after `SETTLE` held reads, where one batch a step stays the choice and the lock
    /// costs records without evening the pictures out: its batches hold fewer than four records on the mean
    /// (`FEW_16`; decided without the way and the ring, which a slow view rarely measures within a step), or the
    /// workers' grant bounds the batch and its read takes less than a quarter of the step (1 ch 5 ns/div: 9 % fewer
    /// locked; the lock holds the read idle most of the step; 4 ch 1 us/div, whose read takes some half of it, showed
    /// 9 % more locked). Once off, no held read measures the settings again, so the decision does not flap; new
    /// settings decide anew: the decision holds for its settings only (`off_for`), and theirs are cold until a held read
    /// measures them. The lock is off too where its cut of `DENSE` records a step or more, as cut or lowered, keeps
    /// less than `KEPT_100` of what an unlocked cadence reads (`unlocked`, `costly`; `set_cut`): those settings run
    /// as main.
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn split(&mut self, stamp: u64, step_us: u64, cap: u32) -> (u32, u32) {
        let read_ns = self.plan(stamp).1;
        let ours = self.stamp == stamp && read_ns > 0 && self.prep_us > 0 && step_us > 0;
        let measured = ours && self.ring_ns > 0 && self.drawn > 0;
        let few = self.records_16 < FEW_16;
        let settled = ours && self.reads >= SETTLE;
        if settled && self.off.is_none() && (few || measured) {
            let carried = self.carried(self.mean_ns, step_us, cap, self.drawn);
            let drawn = self.drawn as u64;
            let workers = measured && self.drawn != u32::MAX && drawn <= carried[0];
            let short = drawn.saturating_mul(read_ns) / 1000 < step_us / 4;
            self.off = Some(few || self.cut_k(&carried) == 0 && workers && short);
            if self.off == Some(true) {
                let why =
                    if few { "its batches hold under four records" } else { "the workers bound it, its read is short" };
                eprintln!("oos-ui hw: the locked cadence is off for these settings ({}; #998)", why);
            }
        }
        if settled && measured && self.off == Some(false) && self.cut.is_none() {
            let carried = self.carried(self.mean_ns, step_us, cap, self.bound_step());
            let k = self.cut_k(&carried);
            let r = (carried[k] / (k as u64 + 1)).clamp(1, u32::MAX as u64) as u32;
            self.free = self.unlocked(step_us, cap);
            self.set_cut((k as u32 + 1, r), "cut");
        }
        if self.off_for(stamp) {
            self.per_step = 0;
            return (0, u32::MAX);
        }
        if let Some((k, r)) = self.cut_of(stamp) {
            self.per_step = k;
            return (k, r);
        }
        self.per_step = 1;
        (1, self.frames(stamp, step_us))
    }

    /// The records a step an unlocked cadence of the settings measured reaches (`split`, what the lock costs): batches
    /// of the unlocked plan (`plan`: one 4 MB read; `cap` where not known) one after the other, each its way from the
    /// read before to the ring's start (`arm_us`), the ring's fill and its read (`ring_ns`, `mean_ns` a record); the
    /// records a step the workers were measured to grant bound it where they are known (`bound`, `costly`). The least fill, the spare and the slot are
    /// the lock's, not in it. Where the workers bound the unlocked cadence and no grant measured them, the estimate is
    /// high: such a view is left off, and runs as main. With the measures of the cadence model's 1 ch 1 us/div Auto
    /// (the way 1.1 ms, 20 and 118 us a record, 140 a read) 208 a step, main's 6,763 a second.
    #[cfg(any(target_os = "linux", test))]
    fn unlocked(&self, step_us: u64, cap: u32) -> u64 {
        let b = if self.plan > 0 { self.plan.min(cap) } else { cap }.max(1) as u64;
        let batch_ns = self.arm_us * 1000 + b * (self.ring_ns + self.mean_ns);
        (step_us * 1000).saturating_mul(b).checked_div(batch_ns).unwrap_or(u64::MAX)
    }

    /// The workers' bound on a step's records as measured (`bound`), `u32::MAX` where none is.
    fn bound_step(&self) -> u32 {
        if self.bound == 0 {
            u32::MAX
        } else {
            self.bound
        }
    }

    /// Whether the cut of the settings keeps less than `KEPT_100` of an unlocked cadence's records a step: of the
    /// estimate when they were cut (`unlocked`), at most what the workers were measured to grant a step since (`bound`:
    /// they bound the unlocked cadence as much), a cut of `DENSE` records a step or more.
    fn costly(&self) -> bool {
        let n = self.cut.map_or(0, |(k, r)| k as u64 * r as u64);
        n >= DENSE && n * 100 < KEPT_100 * self.free.min(self.bound_step() as u64)
    }

    /// The records K batches a step carry, K from 1 to `PER_STEP_MAX` (`split`), at a read of `read_ns` a record, the
    /// workers granting `drawn` a step.
    #[cfg(any(target_os = "linux", test))]
    fn carried(&self, read_ns: u64, step_us: u64, cap: u32, drawn: u32) -> Vec<u64> {
        let n = |k: u64| {
            let share = step_us / k;
            let way = share.saturating_sub(share / SPARE + self.arm_us) * 1000 / (read_ns + self.ring_ns).max(1);
            let room = (share - share / SPARE).saturating_sub(self.prep_us + FILL_MIN_US / k);
            let read = room * 1000 / read_ns.max(1);
            k * way.min(read).min(drawn as u64 / k).min(cap as u64)
        };
        (1..=PER_STEP_MAX as u64).map(n).collect()
    }

    /// The index of the K the cut takes of `carried` (`split`): one, or the K that carries the most where that is more
    /// by `K_GAIN_8` eighths.
    #[cfg(any(target_os = "linux", test))]
    fn cut_k(&self, carried: &[u64]) -> usize {
        let best = (0..carried.len()).max_by_key(|&i| (carried[i], std::cmp::Reverse(i))).unwrap_or(0);
        if carried[best] * 8 >= carried[0] * K_GAIN_8 && carried[best] > carried[0] {
            best
        } else {
            0
        }
    }

    /// The settings of the last read (`read_end`), for a test that measures the reads of a run.
    #[cfg(test)]
    pub(super) fn last_stamp(&self) -> u64 {
        self.done_stamp
    }

    /// The cut of the settings `stamp`, if they are cut (`split`).
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn cut_of(&self, stamp: u64) -> Option<(u32, u32)> {
        self.cut.filter(|_| self.stamp == stamp && !self.off_for(stamp))
    }

    /// Whether the lock is off for the settings `stamp` (`split`): decided for the settings measured last only. Other
    /// settings decide anew: once off, no batch is aimed, no held read measures them (`took`), and an `off` not tied to
    /// its settings left every view after the first one off unlocked until oos-ui restarted (1 ch 1 us/div after
    /// 1 ch 5 ns/div on the DHO924S, 2026-12-09: main's one or two batches a step).
    #[cfg(any(target_os = "linux", test))]
    fn off_for(&self, stamp: u64) -> bool {
        self.stamp == stamp && self.off == Some(true)
    }

    /// Sets the cut to K batches of R records, and says so in the unit's log (`why`). A cut that costs more than the
    /// owner's rule allows (`costly`), when first set or lowered, leaves the lock off for the settings: once, as for
    /// `split`'s other reasons, so it does not flap.
    fn set_cut(&mut self, (k, r): (u32, u32), why: &str) {
        (self.cut, self.cut_late) = (Some((k, r.max(1))), 0);
        eprintln!("oos-ui hw: the locked cadence {}: {} batch(es) of {} records a step (#998)", why, k, r.max(1));
        if self.costly() {
            self.off = Some(true);
            eprintln!(
                "oos-ui hw: the locked cadence is off for these settings ({} records a step against some {} unlocked; \
                 #998)",
                k as u64 * r.max(1) as u64,
                self.free.min(self.bound_step() as u64)
            );
        }
    }

    /// A held read of `count` records of the settings `stamp` ended `late_us` past its slot in a step of `step_us`
    /// (`Slot::read_done`): in the first `CUT_WINDOW` reads of the cut's records after the settings were cut, each
    /// `CUT_LATE` of them that end past it by more than a quarter of the step lower its records by a sixteenth, so that the step's room absorbs the scatter of the
    /// read instead of each batch passing it on to the next. After those, the cut stands but for a short grant: the
    /// step held for the picture (`HELD_STEPS`) takes the scatter, and a cut lowered later changes the pictures' count
    /// within a view that has settled. In a model of the unit's reference view (2026-12-09, 12 runs of 20 s), a cut
    /// that could be lowered at any time was lowered after some seconds in 2 runs, its pictures then 1.2 and 2.6 %
    /// apart (SD); lowered in its first second only, in none (24 runs of each view, 1 ch 1 us/div too). A read short of
    /// the cut's records is not counted: its fill waited for records that did not come (a trigger that paused or
    /// stopped, a signal unplugged), not for its way, and four of them in the first second cut R to some 0.6 of itself
    /// for as long as the settings stayed (review of #1022). Each read of the cut's count waits for all of them, so a
    /// steady view reads none short.
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn kept_slot(&mut self, stamp: u64, (late_us, count): (u64, u32), step_us: u64) {
        let Some((k, r)) = self.cut_of(stamp).filter(|&(_, r)| self.cut_reads < CUT_WINDOW && count >= r) else {
            return;
        };
        self.cut_reads += 1;
        self.cut_late += (late_us > step_us / 4) as u32;
        if self.cut_late >= CUT_LATE {
            self.set_cut((k, r - r / 16), "lowered, its reads late");
        }
    }

    /// The workers granted `frames` of `asked` to one of `per_step` batches a step (`ask`), a grant that `measures`
    /// them (aimed, their whole share of the step, no backlog taken off: `admit` armed ahead or in the place of one):
    /// what they draw a step as far as known (`split`'s choice; `drawn`, a grant of every record asked not lowering
    /// it), and the cut's bound (`bound`): a measured grant short of the ask, until a grant of as many or more. A
    /// grant short of the cut that measures them lowers it to a sixteenth below the grant: one picture short, then the
    /// same records again. A full grant does not raise it (the pictures' count would follow the workers' scatter); a
    /// new view does (`view`). A grant that does not measure them (a new view's first, at their legal minimum before
    /// any cost; a fresh arm's, less what they still have to claim) bounds and lowers nothing: as the most granted
    /// since, a bound from such a grant stayed at the 4 MB plan the batches before the cut ask for, and 1 ch 1 us/div
    /// was cut to 128 records a step after 1 ch 5 ns/div on the DHO924S (`6071f7813`), to 177 after a SINGLE.
    pub(super) fn grant(&mut self, frames: u32, (asked, per_step): (u32, u32), measures: bool) {
        let a_step = frames.saturating_mul(per_step.max(1));
        self.drawn = match (frames >= asked, self.drawn) {
            (false, _) => a_step,
            (true, 0) => u32::MAX,
            (true, d) => d.max(a_step),
        };
        self.bound = match (frames >= asked, measures) {
            (false, true) => a_step.max(1),
            (true, _) if a_step >= self.bound => 0,
            _ => self.bound,
        };
        if let Some((k, _)) = self.cut.filter(|&(_, r)| measures && frames < asked && frames < r) {
            self.set_cut((k, frames - frames / 16), "lowered, its grant short");
        }
    }

    /// `grant` of a grant that measures the workers.
    #[cfg(test)]
    pub(super) fn granted(&mut self, frames: u32, asked: (u32, u32)) {
        self.grant(frames, asked, true);
    }

    /// The cut's bound from the workers' grants (`grant`; 0: none), for a test.
    #[cfg(test)]
    pub(super) fn bound(&self) -> u32 {
        self.bound
    }

    /// The generation of the workers' view (`Workers::view_gen`) before an admission: where it moved on since the cut,
    /// the settings are cut anew from their measures (`split`) and from the next grant, as after their first `SETTLE`
    /// reads. A grant follows the workers' cost of the view, which measurements, the zoom or another mapping change
    /// without new settings: before, a cut lowered while 4 measurements were on stayed low after they were off, until
    /// the settings changed (review of #1022). The view of a steady run keeps its generation, so its cut stands.
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn view(&mut self, gen: Option<u64>) {
        if gen != self.gen {
            self.gen = gen;
            (self.drawn, self.bound, self.cut, self.cut_reads, self.cut_late) = (0, 0, None, 0, 0);
        }
    }

    /// What an admission under the settings `stamp`, `cap` records planned (`lifted`; `plan` unlocked, `one_read`), is
    /// told (`admit`): the read of one record
    /// (us, `planned_us`); how long the thread has for a batch's fill and read in a step of `step_us` (us, as the held
    /// fills and their reads took, at most the step; 0 cold), less twice the least fill (`FILL_MIN_US`): a grant the
    /// workers raise by the thread's drawing reads for so long that the fill keeps its least with as much to spare, or
    /// a fill at its least would move the read past the slot; the most records the batch may arm and the batches a
    /// step (`split`; one: `frames`).
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn ask(&mut self, stamp: u64, step_us: u64, (cap, plan): (u32, u32)) -> (u64, u64, u32, u32) {
        self.plan = plan;
        let fill_us = match self.stamp == stamp {
            true => self.fill_us.min(step_us).saturating_sub(2 * FILL_MIN_US),
            false => 0,
        };
        let (per_step, most) = self.split(stamp, step_us, cap);
        (self.planned_us(stamp, 1), fill_us, most, per_step)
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
    (ahead, (read_us, help_us, most, per_step)): (bool, (u64, u64, u32, u32)),
) -> Option<(u32, crate::board::pipe::Reservation)> {
    let floor = FRAME0_CHECK_MAX_FRAMES as u32 + 1;
    let aimed = aims(per_step, p);
    let (source, bytes) = (aimed.then(|| held_source(p, read_us)), seq::frame_bytes(b, p) as u64);
    let in_place = !ahead && in_place(b, p);
    let (pool, help_ns, cap) = (super::decode::POOL, help_us * 1000, asked(b, most));
    let per_step = per_step.max(1);
    let ask = crate::board::pipe::Ask { cap, floor, pool, ahead, in_place, source, bytes, help_ns, per_step };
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

/// The records a locked batch of `b` (planned by `batch_plan`) may arm once its settings are cut (`ReadCost::split`):
/// the frame ring and the bound of 1000 per ratio, where the 4 MB of one read is what bounds the plan (#998, the locked
/// cadence). Unlocked, a batch of 4 MB reads in less than a step and the next one follows at once; locked, a step
/// takes one batch at its slot, and 4 MB bound 1 ch 1 us/div to some 140 records a step (4,541 a second on the
/// DHO924S, 2026-12-09) where its read and ring fit some 190 in the step (main reads 6,763 a second in batches of 140,
/// about 1.5 a step). The read is split into reads of `bus::MAX_READ` as for one large frame. The plan as it is for
/// SINGLE, the zone trigger and the hardware average, and wherever another bound is the plan's.
#[cfg(any(target_os = "linux", test))]
pub(super) fn lifted(b: &Settings, p: &hz::Params) -> u32 {
    match read_bounds(b, p) {
        Some((by_size, most)) if by_size < most && b.frames == by_size.max(1) => most,
        _ => b.frames,
    }
}

/// The records a batch of `b` arms unlocked, whatever it was granted or cut to: the 4 MB of one read within the frame
/// ring and 1000 per ratio (`batch_plan`); `b`'s own count where another bound is the plan's (`lifted`). What the
/// lock's cost is weighed against (`ReadCost::unlocked`).
#[cfg(any(target_os = "linux", test))]
pub(super) fn one_read(b: &Settings, p: &hz::Params) -> u32 {
    read_bounds(b, p).map_or(b.frames, |(by_size, most)| by_size.min(most).max(1))
}

/// The records of one 4 MB read of `b` and the most a batch may arm (the frame ring, 1000 per ratio); None for SINGLE,
/// the zone trigger and the hardware average, whose plan another bound sets (`lifted`, `one_read`).
#[cfg(any(target_os = "linux", test))]
fn read_bounds(b: &Settings, p: &hz::Params) -> Option<(u32, u32)> {
    let average = matches!(b.mode, oos_hal::dho::acq::Mode::Average { .. });
    if b.single || b.hwzone.is_some() || average {
        return None;
    }
    let by_size = (4_000_000 / oos_hal::dho::seq::frame_bytes(b, p).max(1)) as u32;
    Some((by_size, p.max_frames.min(1000 / p.ratio.max(1)).max(1)))
}

/// A batch `b` of settings cut for the lock (`ReadCost::cut_of`) whose admission aims it (`aims`, of the batches a
/// step `per_step` the admission was told) asks for its cut, not the 4 MB plan (`lifted`).
#[cfg(any(target_os = "linux", test))]
fn lift(b: &mut Settings, p: &hz::Params, armed: &Armed, (stamp, per_step): (u64, u32)) {
    if armed.read.cut_of(stamp).is_some() && aims(per_step, p) {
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
    let read = armed.read.ask(stamp, crate::pacing::period_ns() / 1000, (lifted(b, p), one_read(b, p)));
    if !ahead {
        lift(b, p, armed, (stamp, read.3));
    }
    let free = || match ahead {
        true => armed.reserved.fund(),
        false => {
            funded = admit(b, p, x, (false, read));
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
        // a fresh arm's grant less the records still unclaimed measures the backlog, not the workers
        let measures = reserved.source_left_ns().is_some() && in_place(b, p);
        armed.read.grant(frames, (asked(b, read.2), read.3), measures);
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

/// Longest record whose first batch after a change of settings is left out (`read_with` in `spawn`), in seconds.
pub(super) const FIRST_LEFT_MAX_S: f64 = 0.05;

/// Whether frame 0 of a batch of several frames is left out (issue #5): on unless `acq.frame0 = keep` in
/// system.conf. In a small batch it is kept when its edge is at the trigger point (`frame0_left_out`).
pub(super) fn frame0_drop() -> bool {
    static K: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *K.get_or_init(|| !FRAME0_KEEP.get())
}

pub(super) const FRAME0_KEEP: crate::sysconf::Flag = crate::sysconf::Flag { key: "acq.frame0", env: None, on: "keep" };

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

/// Whether the live read of batch `b` takes only part of its record (`batch_plan`: a screen window, or the record
/// through the FPGA compression): the rest is only in the ring, for the views after a STOP.
pub(super) fn partly_read(b: &Settings) -> bool {
    b.window.is_some() || b.compress > 1
}

/// Looks at the stop condition (every 10 ms of the wait for a batch, `seq::acquire_batch_on`) a STOP lets pass before
/// it cuts that wait: for a record the live read takes only part of, as long as the record takes twice and 50 ms more,
/// so the record being recorded is finished and read, and stays in the ring for the views (issue #47: a STOP cut it,
/// the arm had already written the ring over the record before, and nothing was left but the live window). Without a
/// trigger the STOP comes that much later; other records keep the cut at once.
pub(super) fn hold_grace_looks(b: &Settings, p: &hz::Params) -> u32 {
    if !partly_read(b) || p.rate == 0 {
        return 0;
    }
    let record_ms = p.memsel as f64 * 1e3 / p.rate as f64;
    ((2.0 * record_ms + 50.0) / 10.0).ceil() as u32
}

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
/// being written again): the whole frame for the live compression, the screen window for a deep record when the deep
/// measurements want samples.
pub(super) fn final_replay(
    b: &Settings,
    p: &hz::Params,
    count: u32,
    newest_raw: bool,
    ahead: bool,
    deep: Option<crate::board::policy::deep::Want>,
) -> Option<Settings> {
    if count == 0 || newest_raw || ahead {
        return None;
    }
    if raw_newest(b, p) {
        return Some(oos_hal::dho::seq::raw_settings(b));
    }
    deep.and_then(|_| deep_raw_settings(b, p))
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
