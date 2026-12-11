// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What the acquisition thread hands the draw pipeline (drawpipe.rs, ADR 0059) with each batch, declared here so the
//! board names no signal code (ADR 0074): the read-out buffer (`RawBatch`), how a frame is decoded or where its
//! channels are (`DecodeInto`, `CodesInto`, `CodeLayout`), the frame counters, and the deposit workers as the thread
//! sees them (`Workers`). `drawpipe` implements `Workers` and registers itself when the hardware becomes the source
//! (`register`); before that, and with every other source, the thread finds no workers.

use crate::board::Frame;
use crate::model::NCH;
use std::any::Any;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Where a frame's read-out holds each channel (`fastdraw::Codes`), as the board gives it (`CodesInto`).
#[derive(Clone, Copy)]
pub struct CodeLayout {
    pub stride: usize,
    pub word: [Option<usize>; NCH],
    pub affine: [(f32, f32); NCH],
    pub volt: fn(u16, (f32, f32)) -> f32,
    /// volts of samples a..b of one channel (bytes, stride, word, a, b, affine, out): the board's decode loop
    pub volts: VoltsFn,
}

/// The board's decode loop: (bytes, stride, word, a, b, affine, out).
pub type VoltsFn = fn(&[u8], usize, usize, usize, usize, (f32, f32), &mut Vec<f32>);

/// The board's view of a frame without decoding it: sets every field of the frame but the channel vectors (left
/// empty) as the decode would, and says where the channels are; None where only the decode will do (compressed or
/// with a header).
pub type CodesInto = Arc<dyn Fn(&[u8], &mut Frame) -> Option<CodeLayout> + Send + Sync>;

/// Why a frame that was read was not drawn (ADR 0088 decision 7): each frame `dropped` counts is counted under one
/// cause too, by the place that leaves it out (`Counters::exclude`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// the deposit workers still held every read-out buffer: the batch's frames before the newest were not drawn; or
    /// the drawers' sets of maps (or the Average's runs) were at their bound in the ledger (drawpipe.rs: `Mail`)
    NoBuffer,
    /// the screen takes fewer of a batch's frames (`Shared::take`): the older ones are left out unseen; or a step meant
    /// for K batches whose others never came, left out whole (`drawpipe/later.rs`), its trigger statistics with it
    NotTaken,
    /// left out by the acquisition's own checks: frame 0 held across the arm, a frame whose edge is not at the trigger
    /// point, the first frame after a change of settings
    Filtered,
    /// the queue to the screen was full, or the ledger's retained records at their bound (`Retain::Refused`): its
    /// oldest frame made room
    QueueFull,
    /// recorded, drawn or to be drawn under settings or a mapping the screen no longer shows
    ObsoleteView,
    /// left in a batch that ended before a worker claimed them
    Unclaimed,
}

impl Cause {
    pub const ALL: [Cause; 6] =
        [Cause::NoBuffer, Cause::NotTaken, Cause::Filtered, Cause::QueueFull, Cause::ObsoleteView, Cause::Unclaimed];
}

/// Frames acquired, used (drawn into the picture) and dropped, since the start; the dropped ones also by cause; the
/// places of the pipeline that count the frames they hold (`InFlight`), and the captures lost to a fault.
#[derive(Default)]
pub struct Counters {
    pub acquired: AtomicU64,
    pub used: AtomicU64,
    /// every frame left out (`:SYSTem:STATe?` keeps it as it is, ADR 0088 decision 8). Private: a frame is left out
    /// only through `exclude`, under its cause
    dropped: AtomicU64,
    /// the frames of `dropped` by cause, in the order of `Cause::ALL`
    pub causes: [AtomicU64; Cause::ALL.len()],
    /// frames whose cheap measurements went into the statistics (framestats.rs)
    pub measured: AtomicU64,
    /// C2H reads of the live loop the FPGA did not finish (`hw::dmafault`)
    pub dma_timeouts: AtomicU64,
    /// frames of a batch the acquisition thread counted acquired and has not handed on (fed, queued or left out) yet
    pub intake: AtomicU64,
    /// frames of the batches fed to the deposit workers that nobody has claimed yet (drawpipe.rs: `Batch`)
    pub unclaimed: AtomicU64,
    /// frames a drawer claimed and the screen has not merged yet: being drawn, in a drawer's maps, parked, in the
    /// mailbox, or folded into a run of the software Average (drawpipe.rs)
    pub drawing: AtomicU64,
    /// acquisitions whose mandatory read failed (a batch, a roll or scan read, hardware segments): the FPGA recorded
    /// frames that were never read, how many is unknown. Counted per failed read, never as frames, and not in
    /// `acquired`
    pub unknown: AtomicU64,
}

/// The frames counted acquired and neither used nor left out yet, by the place that holds them (ADR 0088 decision 7),
/// each read from its place (`Counters::in_flight`), never worked out from the other counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InFlight {
    /// `Counters::intake`
    pub intake: u64,
    /// in the queue to the screen (`Shared::queued`)
    pub queue: u64,
    /// `Counters::unclaimed`
    pub unclaimed: u64,
    /// `Counters::drawing`
    pub drawing: u64,
    /// a record the screen holds across its steps: the protocol trigger's candidate while its decode runs
    pub held: u64,
}

impl InFlight {
    pub fn total(&self) -> u64 {
        self.intake + self.queue + self.unclaimed + self.drawing + self.held
    }
}

/// The process's counters (the acquisition thread, the workers and the UI add to them).
pub fn counters() -> &'static Counters {
    static C: OnceLock<Counters> = OnceLock::new();
    C.get_or_init(Counters::default)
}

impl Counters {
    pub fn add(c: &AtomicU64, n: u64) {
        c.fetch_add(n, Ordering::Relaxed);
    }
    /// `n` frames left out for `cause`: counted as dropped and under their cause.
    pub fn exclude(&self, cause: Cause, n: u64) {
        Counters::add(&self.dropped, n);
        Counters::add(&self.causes[cause as usize], n);
    }
    /// The dropped frames by cause (`Cause::ALL`'s order), each bucket read once, and their sum: one consistent
    /// reply, whatever a producer adds meanwhile (`dropped` itself may already hold a frame whose bucket does not yet).
    pub fn by_cause(&self) -> ([u64; Cause::ALL.len()], u64) {
        let named: [u64; Cause::ALL.len()] = std::array::from_fn(|i| self.causes[i].load(Ordering::Relaxed));
        (named, named.iter().sum())
    }
    /// (acquired, used, dropped)
    pub fn read(&self) -> (u64, u64, u64) {
        (self.acquired.load(Ordering::Relaxed), self.used.load(Ordering::Relaxed), self.dropped.load(Ordering::Relaxed))
    }
    /// `n` frames of a batch acquired: into the acquisition thread's intake first, then counted (`acquired` read with
    /// Acquire finds them in the intake or further on).
    pub fn acquire(&self, n: u64) {
        Counters::add(&self.intake, n);
        self.acquired.fetch_add(n, Ordering::Release);
    }
    /// `n` frames move from the place `from` to the place `to`: added there before they are taken from here (Release),
    /// so a reader of `from` and then `to` (`in_flight`) never finds them in neither.
    pub fn hand(from: &AtomicU64, to: &AtomicU64, n: u64) {
        Counters::add(to, n);
        Counters::leave(from, n);
    }
    /// `n` frames of the place `from` handed on after they arrived where they go: to the queue, which counts its own,
    /// to a cause, or to the screen's step, which counts them used.
    pub fn leave(from: &AtomicU64, n: u64) {
        let held = from.fetch_sub(n, Ordering::Release);
        debug_assert!(held >= n, "a place gave {} frames and held {}", n, held);
    }
    /// `n` frames of the place `from` left out for `cause` (`exclude`), then taken from the place.
    pub fn exclude_from(&self, from: &AtomicU64, cause: Cause, n: u64) {
        self.exclude(cause, n);
        Counters::leave(from, n);
    }
    /// `n` frames of the acquisition thread's intake left out for `cause`.
    pub fn exclude_intake(&self, cause: Cause, n: u64) {
        self.exclude_from(&self.intake, cause, n);
    }
    /// The frames in flight, the places read in the order frames pass them (`queue` reads the queue to the screen,
    /// `held` is the screen's own). Read while the pipeline runs, a frame that moves on meanwhile can show in two
    /// places, never in none (`hand`): with acquired read before them (Acquire) and used and dropped after them,
    /// acquired is at most used plus dropped plus in flight, and equal when nothing moved, but for the routes not
    /// counted yet (docs/scpi.md: records the zone or protocol trigger refuses in software, a protocol trigger
    /// candidate dropped). The screen's step holds frames between taking them and counting them used, in no place: it
    /// ends before the screen answers a query.
    pub fn in_flight(&self, queue: impl FnOnce() -> u64, held: u64) -> InFlight {
        let intake = self.intake.load(Ordering::Acquire);
        let queue = queue();
        let unclaimed = self.unclaimed.load(Ordering::Acquire);
        InFlight { intake, queue, unclaimed, drawing: self.drawing.load(Ordering::Acquire), held }
    }
    /// The answer of `:SYSTem:PIPeline:COUNt?`: acquired, used, dropped, the causes, in flight (`in_flight`, read in
    /// that order) and unknown.
    pub fn answer(&self, queue: impl FnOnce() -> u64, held: u64) -> String {
        let acquired = self.acquired.load(Ordering::Acquire);
        let in_flight = self.in_flight(queue, held).total();
        let used = self.used.load(Ordering::Relaxed);
        // the dropped total of this reply is the sum of the causes it reads, so the two always agree
        let (named, dropped) = self.by_cause();
        let causes: Vec<String> = named.iter().map(u64::to_string).collect();
        let unknown = self.unknown.load(Ordering::Relaxed);
        format!("{},{},{},{},{},{}", acquired, used, dropped, causes.join(","), in_flight, unknown)
    }
}

/// A read-out buffer of the board (the acquisition thread's DMA target), lent to the workers.
pub trait RawBatch: Send + Sync {
    fn bytes(&self) -> &[u8];
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send>;
}

/// Decodes the frame bytes into a kept frame (the board's decoder with the batch's settings).
pub type DecodeInto = Arc<dyn Fn(&[u8], &mut Frame) + Send + Sync>;

/// One batch for the workers (`Workers::feed`): frames `first..frames` of `fb` bytes in `raw`, recorded under settings
/// stamp `stamp`, decoded with `decode` or drawn from their words with `codes`. `frames` is the end of that range, not
/// a count from `first`: the frames of the batch from frame 0 that the workers take (the acquisition thread passes all
/// but the newest, which it queues itself; all where they admitted the newest, `newest`, whose queued copy is then for
/// the screen's other readers), and `first` how many of them at the start are left out.
pub struct Feed {
    pub raw: Box<dyn RawBatch>,
    pub fb: usize,
    pub first: usize,
    pub frames: usize,
    pub stamp: u64,
    /// the number (`Frame::seq`) of frame 0 of the batch
    pub seq0: u64,
    /// the frame of `raw` that is the batch's newest record, and the view generation that admitted it to be drawn
    /// inside the batch (`Workers::admits_newest`); None where none did
    pub newest: Option<(usize, u64)>,
    pub decode: DecodeInto,
    pub codes: Option<CodesInto>,
    /// the board's read-out buffers in all (its policy): the workers' ledger charges no more of them
    pub pool: usize,
    /// the batch's admission, taken before its arm (`Workers::admit`): its buffer is lent with the charge reserved
    /// then; empty where the batch was armed without one
    pub reservation: Reservation,
}

/// What the board asks the workers to admit before it arms a batch (`Workers::admit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ask {
    /// the batch's planned frames, uncapped
    pub cap: u32,
    /// the board's legal minimum for it
    pub floor: u32,
    /// the board's read-out buffers in all (its policy)
    pub pool: usize,
    /// armed ahead, while the batch before is read: funded before its own read
    pub ahead: bool,
    /// a fresh arm in the place of a batch armed ahead: the board arms none ahead for its record (live compression and
    /// a screen window keep the ring for the read again at STOP, or arming ahead is off), so every batch is armed fresh
    /// after the one before was fed. Its funding bounds its backlog as the readers' places bound that of a batch armed
    /// ahead: its grant subtracts no records still unclaimed
    pub in_place: bool,
    /// the board's plan of its source, from which with the workers' own projection follows the screen step the batch
    /// is meant for; None where the board has none
    pub source: Option<Source>,
    /// the bytes of one of its records as read (0: not known): a new view's cost follows the last one's by them
    pub bytes: u64,
    /// how long the acquisition thread has in a step for the fill and the read of a batch (ns, as the batches before
    /// it took): it draws for the workers in what the read of the records leaves, the held fill (`Workers::help`,
    /// `Workers::frame_ns`); 0 where it does not
    pub help_ns: u64,
    /// the batches the board reads a step, of equal records, a step's share apart (0 and 1: one; #998, the locked
    /// cadence, `ReadCost::split`): the workers aim that many at a step and grant each its share of it
    pub per_step: u32,
    /// one batch a step read back to back (`acq.flow`), its source the fill and read of the whole batch: the workers
    /// aim it at the step its source makes, the step of the batch before included (`Ledger::step_shared`)
    pub shares: bool,
}

/// The board's plan of a batch's source (`Ask::source`), in ns: how long one record lasts, and the read of one record
/// as the board measured it (a record's share of the play and DMA read after the fill). The fill between them is not
/// planned in: the board ends it at the source's deadline (#998, the locked cadence), so a batch is meant for the
/// earliest step its first record and its read can make, and the workers' ledger at no step before the one after the
/// last batch's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    pub record_ns: u64,
    pub read_ns: u64,
}

impl Source {
    /// The least source time of a batch (ns): its first record, then its read.
    pub fn ns(&self) -> u64 {
        self.record_ns.saturating_add(self.read_ns)
    }
}

/// The workers' admission of one batch (`Workers::admit`), opaque to the board (ADR 0074): kept from before the arm
/// through the read and handed on with the batch (`Feed::reservation`). Dropped before its batch is read, the batch is
/// cancelled and the workers count it; read and not fed, it goes back unused (`unused`).
#[derive(Default)]
pub struct Reservation(Option<Box<dyn Reserved>>);

/// The workers' side of a `Reservation`.
pub trait Reserved: Send {
    /// funded before its batch is read: true once its charge is taken
    fn fund(&mut self) -> bool;
    /// its batch was read and is not fed: given back, no cancellation
    fn unused(self: Box<Self>);
    /// its batch was read: the source's stage complete
    fn read(&mut self) {}
    /// its batch delivered `delivered` records: its membership sealed, the places no record filled given back
    fn seal(&mut self, delivered: u32) {
        let _ = delivered;
    }
    /// the time left (ns) until its batch's source is due for the screen step it is meant for (recorded and read,
    /// `Ask::source`); None without a target
    fn source_left_ns(&self) -> Option<u64> {
        None
    }
    /// the charge in their ledger of the batch's newest record, taken when it was funded, for the queue to the screen
    fn retained(&mut self) -> Option<Box<dyn Held>> {
        None
    }
    /// the workers' own type again, with the batch (`Workers::feed`)
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send>;
}

impl Reservation {
    pub fn new(r: Box<dyn Reserved>) -> Reservation {
        Reservation(Some(r))
    }
    /// Funded before its batch is read (a batch armed ahead is admitted unfunded): true once it is, and always
    /// without a reservation of the workers.
    pub fn fund(&mut self) -> bool {
        self.0.as_mut().is_none_or(|r| r.fund())
    }
    /// Its batch was read: its source complete, stamped in the workers' record of it.
    pub fn read(&mut self) {
        if let Some(r) = self.0.as_mut() {
            r.read();
        }
    }
    /// Its batch delivered `delivered` records (counted acquired): sealed once, the places no record filled given back
    /// with no exclusion (draw-pipeline plan, step 3b, reservation and delivery).
    pub fn seal(&mut self, delivered: u32) {
        if let Some(r) = self.0.as_mut() {
            r.seal(delivered);
        }
    }
    /// The time left (ns) until its batch's read is due (`Reserved::source_left_ns`: the workers' deadline of its
    /// source less the way besides the drawing, `ledger::way_ns`): the board plans its fill against it (ADR 0088
    /// decision 1). None without a reservation or a target.
    pub fn source_left_ns(&self) -> Option<u64> {
        self.0.as_ref().and_then(|r| r.source_left_ns())
    }
    /// The charge of its batch's newest record, funded with it, for the queue to the screen (`board::Kept`); None
    /// without one (the queue charges the record itself).
    pub fn retained(&mut self) -> Option<Box<dyn Held>> {
        self.0.as_mut().and_then(|r| r.retained())
    }
    /// Its batch was read and is not fed.
    pub fn unused(self) {
        if let Some(r) = self.0 {
            r.unused();
        }
    }
    /// The workers' own reservation, None where there is none.
    pub fn into_any(self) -> Option<Box<dyn Any + Send>> {
        self.0.map(Reserved::into_any)
    }
}

/// The acquisition thread's share of the deposit work, kept by the thread between batches: the workers' own state,
/// made by them on the first `Workers::help`.
#[derive(Default)]
pub struct Helper(pub Option<Box<dyn Any + Send>>);

/// The deposit workers as the acquisition thread sees them (drawpipe.rs: `Pipe`).
pub trait Workers: Sync {
    /// They take batches: the UI published a view the fast path applies to.
    fn accepting(&self) -> bool;
    /// The generation of their current view when it admits the newest record `f` of a batch to be drawn inside that
    /// batch (ADR 0098; draw-pipeline plan, step 2a), None when it does not. The producer asks once, after its filters
    /// and before it feeds the batch, and that one answer marks the record `Frame::drawn` and goes with the batch
    /// (`Feed::newest`): the workers draw the record under that generation only. Without a view of their own, None.
    fn admits_newest(&self, f: &Frame) -> Option<u64> {
        let _ = f;
        None
    }
    /// The admission of a batch before it is armed (ADR 0088 decision 2; draw-pipeline plan, step 3b, `Ask`): the
    /// frames they draw in seven eighths of a screen step (a whole one for a batch aimed at a step of its own) less
    /// what they still have to claim, up to `cap` (the batch's planned frames) and not below the board's legal `floor`
    /// for it, with the reservation that funds the batch's buffer among the board's `pool` of read-out buffers and
    /// names the screen step the batch is meant for. A batch armed `ahead` comes with an unfunded reservation, funded
    /// before its read (`Reservation::fund`), and its ceiling subtracts no backlog: the readers' places (`pool - 1`)
    /// bound it instead. Its read is funded only when one is free, so the readers then hold at most `pool - 2` other
    /// batches (the one fed just before it, with the board's pool of three), each at most one grant: with its own
    /// records at most `pool - 1` grants are in flight. What is unclaimed at its prearm belongs to the batch whose
    /// place it takes. None declines the batch: the board does not arm it on their account. Without a measure and a
    /// ledger of their own, `cap` and an empty reservation.
    fn admit(&self, ask: Ask) -> Option<(u32, Reservation)> {
        Some((ask.cap, Reservation::default()))
    }
    /// The board gave up an arm opportunity without a funded admission: counted as blocked (ADR 0088 decision 12),
    /// apart from the records read and left out.
    fn blocked(&self) {}
    /// Read-out buffers they hold (fed and not back in the pool of `take_buffer` yet, charged to their readers in the
    /// workers' ledger). Without a count of their own, none.
    fn lent(&self) -> usize {
        0
    }
    /// The START gate (ADR 0098): Ok when no read-out buffer of a stopped run is still with a reader, else how many
    /// are. Without a ledger of their own, by `lent`.
    fn teardown(&self) -> Result<(), usize> {
        match self.lent() {
            0 => Ok(()),
            n => Err(n),
        }
    }
    /// One record the board keeps beyond its batch (`Kept`: the queue to the screen, the record of a STOP), charged
    /// in their ledger before it is kept (ADR 0098). Without a ledger of their own, `Retain::Free`.
    fn retain(&self) -> Retain {
        Retain::Free
    }
    /// A buffer back from the workers, to read the next batch into (None: all are still out).
    fn take_buffer(&self) -> Option<Box<dyn Any + Send>>;
    /// A batch for the workers; its buffer comes back through `take_buffer` when it is drawn.
    fn feed(&self, feed: Feed);
    /// The thread draws a few frames while it waits for the next batch; false when there was nothing to draw.
    fn help(&self, h: &mut Helper) -> bool;
    /// What a frame of the current view costs them (ns), as measured: the longest one `help` may take. None where
    /// nothing is measured, or without a measure of their own.
    fn frame_ns(&self) -> Option<u64> {
        None
    }
    /// The generation of their current view, which a change of the picture's mapping, its measurements or its zoom
    /// moves on also where the settings stay (the board's locked cadence cuts anew on it, `ReadCost::view`). None
    /// without a view of their own.
    fn view_gen(&self) -> Option<u64> {
        None
    }
    /// The wait is over: the thread hands on what it drew.
    fn help_done(&self, h: &mut Helper);
}

/// A charge of the workers' ledger for a record the board keeps (`Workers::retain`): given back by `release` when the
/// record leaves; dropped without it, it stays charged.
pub trait Held: Send {
    fn release(self: Box<Self>);
}

/// What the workers' ledger says to a record the board would keep (`Workers::retain`).
pub enum Retain {
    /// charged to the retained records until it leaves
    Charged(Box<dyn Held>),
    /// the retained records are at their bound: room is made as in a full queue, counted in these counters
    Refused(&'static Counters),
    /// no ledger: kept without a charge
    Free,
}

/// `Workers::retain` of the workers while the source is the hardware. In a test only of the ones `stand_in` gave the
/// calling thread: a test's records are never charged to another test's ledger.
pub fn retain() -> Retain {
    #[cfg(test)]
    let w = STAND_IN.with(|s| s.get());
    #[cfg(not(test))]
    let w = WORKERS.get().and_then(|get| get());
    w.map_or(Retain::Free, |w| w.retain())
}

/// The workers' getter, registered by the draw pipeline (`register`).
static WORKERS: OnceLock<fn() -> Option<&'static dyn Workers>> = OnceLock::new();

/// Registers the getter of the workers (drawpipe.rs, when the hardware becomes the source); the first one stays.
pub fn register(get: fn() -> Option<&'static dyn Workers>) {
    let _ = WORKERS.set(get);
}

/// The workers while the source is the hardware, else None. In a test, the ones `stand_in` gave the calling thread
/// first.
pub fn workers() -> Option<&'static dyn Workers> {
    #[cfg(test)]
    if let Some(w) = STAND_IN.with(|s| s.get()) {
        return Some(w);
    }
    WORKERS.get().and_then(|get| get())
}

#[cfg(test)]
thread_local! {
    /// tests: the workers of the acquisition loop run on this thread (`stand_in`)
    static STAND_IN: std::cell::Cell<Option<&'static dyn Workers>> = const { std::cell::Cell::new(None) };
}

/// Gives the acquisition loop run on the calling thread `w` as its workers (tests: the live run's stand-in, on its one
/// thread) while the guard lives. The guard puts back what was before when it is dropped, a panic included.
#[cfg(test)]
pub fn stand_in(w: &'static dyn Workers) -> StandIn {
    StandIn(STAND_IN.with(|s| s.replace(Some(w))))
}

/// The guard of `stand_in`: the thread's workers before it.
#[cfg(test)]
pub struct StandIn(Option<&'static dyn Workers>);

#[cfg(test)]
impl Drop for StandIn {
    fn drop(&mut self) {
        STAND_IN.with(|s| s.set(self.0));
    }
}

#[cfg(test)]
mod cause_tests {
    use super::*;

    #[test]
    fn the_total_of_a_reply_is_the_sum_of_its_causes() {
        let c = Counters::default();
        c.exclude(Cause::ObsoleteView, 4);
        c.exclude(Cause::NoBuffer, 1);
        assert_eq!(c.by_cause(), ([1, 0, 0, 0, 4, 0], 5));
        assert_eq!(c.read(), (0, 0, 5));
        // a producer between its two increments: the total of the reply follows the buckets it read, never the other
        // way round (ichnograph's schedule on #771)
        Counters::add(&c.dropped, 3);
        let (named, total) = c.by_cause();
        assert_eq!((named.iter().sum::<u64>(), total), (5, 5));
        Counters::add(&c.causes[Cause::Unclaimed as usize], 3);
        assert_eq!(c.by_cause(), ([1, 0, 0, 0, 4, 3], 8));
    }

    /// Workers with only what a stand-in must declare.
    struct Bare;

    impl Workers for Bare {
        fn accepting(&self) -> bool {
            true
        }
        fn take_buffer(&self) -> Option<Box<dyn Any + Send>> {
            None
        }
        fn feed(&self, _: Feed) {}
        fn help(&self, _: &mut Helper) -> bool {
            false
        }
        fn help_done(&self, _: &mut Helper) {}
    }

    // Break it catches (draw-pipeline plan, step 2a): workers without a view of their own admitting a newest record
    // to be drawn inside its batch, so the producer would mark it drawn.
    #[test]
    fn workers_without_a_view_admit_no_newest_record() {
        assert_eq!(Bare.admits_newest(&Frame::default()), None);
        let f = Frame { seq: 3, ch: [vec![0.0; 8], vec![], vec![], vec![]], ..Default::default() };
        assert_eq!(Bare.admits_newest(&f), None);
    }
}
