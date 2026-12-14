// SPDX-License-Identifier: GPL-2.0-or-later

//! The frame clock of the loop on the scope (`Device::pass` in main.rs): when the next step of the screen starts.
//!
//! `pacing.clock = flip` in system.conf, the default (verified on the unit, DHO924S 2026-11-25): a step is due at every
//! `DIVISOR`th vblank of the panel, which the DRM file reports as a sequence event (`drm::Display::ask_vblank`). The
//! panel's refresh comes from its mode (about 97.4 Hz on the DHO900 by the fork's measurement, assumed here: 32.5
//! pictures a second, and no beat against the panel). When the panel's last flip is still in work at that vblank, the
//! step is held and starts as soon as it is done; the GPU helper's last frame is waited for inside the step, after the
//! new frame's layers (main.rs `frame`), so the two overlap. Without a vblank event for `FALLBACK`
//! (the start, a CRTC that refuses them) the timer runs until events come again. `pacing.clock = timer`, a monitor on
//! HDMI (a refresh of its own) and every build without the panel: the timer alone, a step `TIMER` after the last one
//! began, 30 pictures a second at most.
//!
//! The loop publishes its steps (`Steps`): the step that began last, when the next one is to begin (`Pacer::next_start`)
//! and the period, which the deposit workers' admission on the acquisition thread reads for the step a batch is meant
//! for (draw-pipeline plan, step 3b).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The timer's period: 30 steps a second.
pub const TIMER: Duration = Duration::from_nanos(1_000_000_000 / 30);
/// No vblank event for this long: the timer.
pub const FALLBACK: Duration = Duration::from_millis(50);
/// Vblanks per step on the flip clock.
pub const DIVISOR: u64 = 3;

/// The period of a step (ns): on the flip clock `DIVISOR` vblanks of a panel of `refresh_hz`, else (None, or a refresh
/// that is not one) the timer's, `TIMER` exactly. What the screen's work may take in a step follows from it
/// (`Ui::fast_budget`), and what the deposit workers admit (`period_ns`).
pub fn period_ns_of(refresh_hz: Option<f64>) -> u64 {
    match refresh_hz.filter(|&hz| (20.0..=240.0).contains(&hz)) {
        Some(hz) => (DIVISOR as f64 * 1e9 / hz) as u64,
        None => TIMER.as_nanos() as u64,
    }
}

/// `period_ns_of` in ms.
pub fn period_ms_of(refresh_hz: Option<f64>) -> f32 {
    period_ns_of(refresh_hz) as f32 / 1e6
}

/// A vblank of a panel of `refresh_hz` (`Pacer::next_start`): a step's period on the flip clock over `DIVISOR`.
pub fn vblank_of(refresh_hz: f64) -> Duration {
    Duration::from_nanos(period_ns_of(Some(refresh_hz)) / DIVISOR)
}

/// The period of a step now (ms).
pub fn period_ms() -> f32 {
    period_ns() as f32 / 1e6
}

/// The period of a step now (ns), as the frame loop published it (`Steps`).
pub fn period_ns() -> u64 {
    steps().period_ns()
}

/// The period of a step and when the next one begins, the last one having begun at `last`: on the vblanks while their
/// events come (`flip`: the pacer and the panel's refresh, `Pacer::next_start`), else on the timer, `TIMER` after
/// `last`.
pub fn clock_of(flip: Option<(&Pacer, f64)>, now: Instant, last: Instant) -> (u64, Instant) {
    match flip {
        Some((p, hz)) if !p.on_timer(now) => (period_ns_of(Some(hz)), p.next_start(now, last, vblank_of(hz))),
        _ => (period_ns_of(None), last + TIMER),
    }
}

/// One look of the frame loop at its clock (main.rs `frame_due`): whether a step begins now, on the vblanks (`flip`;
/// `busy`: the panel's flip still in work) or on the timer, the last one having begun at `last`. While none begins, the
/// period and the next start are published together (`Steps::clock`); a step that begins publishes them with its number
/// (`begin`). So the next start published is always the one of the step after the step published.
pub fn look(steps: &Steps, mut flip: Option<(&mut Pacer, f64)>, now: Instant, last: Instant, busy: bool) -> bool {
    let due = match flip.as_mut() {
        Some((p, _)) => p.due(now, last, busy),
        None => timer_due(now, last),
    };
    if !due {
        let (period, next) = clock_of(flip.as_ref().map(|(p, hz)| (&**p, *hz)), now, last);
        steps.clock(period, next);
    }
    due
}

/// A step begins at `now` (main.rs `frame`, after `look` found it due): its number, the period and the start of the
/// step after it, published together (`Steps::started`).
pub fn begin(steps: &Steps, flip: Option<(&Pacer, f64)>, now: Instant) {
    let (period, next) = clock_of(flip, now, now);
    steps.started(period, next);
}

/// What the frame loop publishes of its steps (draw-pipeline plan, step 3b, original target): the number of the step
/// that began last (0 before the first), when the next one is to begin, and the period, times in ns on `now_ns`'s
/// clock (`next_ns` 0: not published).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub step: u64,
    pub next_ns: u64,
    pub period_ns: u64,
}

/// The step clock: the frame loop writes it (`look`, `begin`), the admission on the acquisition thread reads it
/// (`Snapshot`), as one snapshot without a lock: a write makes `seq` odd while it lasts, and a read that saw it odd or
/// changed looks again, a few times at most (`read`). One writer: the frame loop's thread (a test its own `Steps`).
pub struct Steps {
    seq: AtomicU64,
    step: AtomicU64,
    next_ns: AtomicU64,
    period_ns: AtomicU64,
    /// tests: the time `now_ns` gives (0: the clock)
    #[cfg(test)]
    now: AtomicU64,
}

/// The frame loop's step clock.
pub fn steps() -> &'static Steps {
    static S: Steps = Steps::new();
    &S
}

/// The start of the clock of `Steps` (its first use).
fn epoch() -> Instant {
    static E: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *E.get_or_init(Instant::now)
}

/// Looks of `Steps::read` at a snapshot being written before it gives up.
const READ_TRIES: usize = 4;

impl Steps {
    /// Nothing published, the timer's period.
    pub const fn new() -> Steps {
        Steps {
            seq: AtomicU64::new(0),
            step: AtomicU64::new(0),
            next_ns: AtomicU64::new(0),
            period_ns: AtomicU64::new(TIMER.as_nanos() as u64),
            #[cfg(test)]
            now: AtomicU64::new(0),
        }
    }

    /// `t` on the clock of the snapshots (ns since its start; 0 for a time before it).
    pub fn ns(t: Instant) -> u64 {
        t.saturating_duration_since(epoch()).as_nanos().min(u64::MAX as u128) as u64
    }

    /// Now on the clock of the snapshots (tests: the time injected with `set_now`).
    pub fn now_ns(&self) -> u64 {
        #[cfg(test)]
        if let n @ 1.. = self.now.load(Ordering::Relaxed) {
            return n;
        }
        Steps::ns(Instant::now())
    }

    /// Tests: `now_ns` gives `ns`.
    #[cfg(test)]
    pub fn set_now(&self, ns: u64) {
        self.now.store(ns, Ordering::Relaxed);
    }

    /// The period published last: one field, whole by itself, also while a write is in the way of `read`.
    pub fn period_ns(&self) -> u64 {
        self.period_ns.load(Ordering::Relaxed)
    }

    /// The last snapshot published, whole; None when a write was in the way at each of `READ_TRIES` looks. The reader
    /// never waits for the writer: the acquisition thread runs at a real-time priority and can preempt the frame loop
    /// in the middle of a write on the same core, which then would not finish while the reader spins.
    ///
    /// Ordering: the first load of `seq` acquires the release store that ended the write it reads. The second may be
    /// relaxed: when a field load reads a value of a later write, the writer's release fence (after it made `seq` odd)
    /// synchronizes with the acquire fence below, so that odd `seq` is visible to the second load, which then differs.
    pub fn read(&self) -> Option<Snapshot> {
        for _ in 0..READ_TRIES {
            let s = self.seq.load(Ordering::Acquire);
            if s & 1 == 0 {
                let snap = self.fields();
                std::sync::atomic::fence(Ordering::Acquire);
                if self.seq.load(Ordering::Relaxed) == s {
                    return Some(snap);
                }
            }
            std::hint::spin_loop();
        }
        None
    }

    /// The fields as they are; whole for the writer, the only one that changes them.
    fn fields(&self) -> Snapshot {
        Snapshot {
            step: self.step.load(Ordering::Relaxed),
            next_ns: self.next_ns.load(Ordering::Relaxed),
            period_ns: self.period_ns.load(Ordering::Relaxed),
        }
    }

    /// The writer's one way in (the frame loop's thread): `snap` published as a whole.
    fn write(&self, snap: Snapshot) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.step.store(snap.step, Ordering::Relaxed);
        self.next_ns.store(snap.next_ns, Ordering::Relaxed);
        self.period_ns.store(snap.period_ns, Ordering::Relaxed);
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    /// A step began: its number, the period and the start of the step after it, together. Every step counts, one
    /// without a merge too.
    pub fn started(&self, period_ns: u64, next: Instant) {
        let s = self.fields();
        self.write(Snapshot { step: s.step + 1, next_ns: Steps::ns(next), period_ns });
    }

    /// No step began: the period and the next start as projected now (a vblank event, the flip done, the timer instead
    /// of the vblanks), together, written only when that changes them. Before the first step only the period.
    pub fn clock(&self, period_ns: u64, next: Instant) {
        let s = self.fields();
        let next_ns = if s.step > 0 { Steps::ns(next) } else { 0 };
        if (s.next_ns, s.period_ns) != (next_ns, period_ns) {
            self.write(Snapshot { next_ns, period_ns, ..s });
        }
    }

    /// Tests: `snap` published.
    #[cfg(test)]
    pub fn publish(&self, snap: Snapshot) {
        self.write(snap);
    }

    /// Tests: a write begun and not finished (the writer preempted in its middle), or finished again.
    #[cfg(test)]
    pub fn stall(&self, stalled: bool) {
        let s = self.seq.load(Ordering::Relaxed);
        if (s & 1 == 1) != stalled {
            self.seq.store(s.wrapping_add(1), Ordering::Release);
        }
    }
}

/// The clock `pacing.clock` chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    Flip,
    Timer,
}

impl Clock {
    /// The clock of a `pacing.clock` value: `timer`, else the flip clock.
    pub fn of(v: Option<&str>) -> Clock {
        if v == Some("timer") {
            Clock::Timer
        } else {
            Clock::Flip
        }
    }
}

/// On the timer: whether a step starts at `now` when the last one began at `last`.
pub fn timer_due(now: Instant, last: Instant) -> bool {
    now.saturating_duration_since(last) >= TIMER
}

/// On the timer: how long until the next step.
pub fn timer_wait(now: Instant, last: Instant) -> Duration {
    (last + TIMER).saturating_duration_since(now)
}

/// The flip clock's state (the pure part: the loop hands it the events and the time).
#[derive(Debug)]
pub struct Pacer {
    divisor: u64,
    /// the vblank a step was last due at
    anchor: Option<u64>,
    /// when the last vblank event came, and its vblank
    seen: Option<Instant>,
    last: Option<u64>,
    /// a step due at a vblank and not started yet
    held: bool,
    /// on the timer at the last look
    timer: bool,
    /// how often the clock went from the vblanks to the timer
    pub fallbacks: u32,
}

impl Pacer {
    pub fn new(divisor: u64) -> Pacer {
        Pacer { divisor: divisor.max(1), anchor: None, seen: None, last: None, held: false, timer: true, fallbacks: 0 }
    }

    /// A vblank event read at `now`, with its sequence number: a step is due at the first one, and then at one
    /// `divisor` vblanks or more after the vblank of the last due step (a vblank missed while the loop was busy only
    /// shifts the cadence). A newer due vblank replaces a held one.
    pub fn vblank(&mut self, seq: u64, now: Instant) {
        (self.seen, self.last) = (Some(now), Some(seq));
        if self.anchor.is_none_or(|a| seq < a || seq - a >= self.divisor) {
            (self.anchor, self.held) = (Some(seq), true);
        }
    }

    /// The vblank the next event is to come at (None: the next one, whichever).
    pub fn next(&self) -> Option<u64> {
        self.anchor.map(|a| a + self.divisor)
    }

    /// A step is held: due, and the panel's flip was in work.
    #[cfg(test)]
    pub fn held(&self) -> bool {
        self.held
    }

    /// On the timer: no vblank event for `FALLBACK`.
    pub fn on_timer(&self, now: Instant) -> bool {
        self.seen.is_none_or(|t| now.saturating_duration_since(t) >= FALLBACK)
    }

    /// Whether a step starts at `now`; `last`: when the last one began, `busy`: the panel's flip still in work. On the timer the step itself waits for them, as it always did.
    pub fn due(&mut self, now: Instant, last: Instant, busy: bool) -> bool {
        let timer = self.on_timer(now);
        self.fallbacks += (timer && !self.timer && self.seen.is_some()) as u32;
        self.timer = timer;
        if timer {
            self.held = false;
            return timer_due(now, last);
        }
        let go = self.held && !busy;
        self.held &= !go;
        go
    }

    /// When the next step is to begin (the step clock, `Steps`): on the timer `TIMER` after the last one began
    /// (`last`); on the vblanks, at the vblank it is due at, projected from the last event by a vblank of `vblank`
    /// each, or at the next vblank while a due step is held for the panel's flip (the flip is done with it).
    pub fn next_start(&self, now: Instant, last: Instant, vblank: Duration) -> Instant {
        match (self.seen, self.last) {
            (Some(t), Some(q)) if !self.on_timer(now) => {
                let due = if self.held { q + 1 } else { self.next().unwrap_or(q + 1) };
                t + vblank * due.saturating_sub(q).clamp(1, self.divisor) as u32
            }
            _ => last + TIMER,
        }
    }

    /// How long the loop may wait for inputs before it looks again; a vblank event or the flip's event ends the wait
    /// earlier (main.rs adds the display's descriptor).
    pub fn wait(&self, now: Instant, last: Instant) -> Duration {
        match self.seen.filter(|_| !self.on_timer(now)) {
            Some(t) => (t + FALLBACK).saturating_duration_since(now),
            None => timer_wait(now, last),
        }
    }
}

/// What a read of the DRM file gave (events: a type and a length, u32 each, then their data): the number of
/// flip-complete events (`DRM_EVENT_FLIP_COMPLETE`, 2) and the sequence number of the last vblank event
/// (`DRM_EVENT_CRTC_SEQUENCE`, 3: user data, time in ns, then the sequence as u64 at byte 24).
pub fn drm_events(buf: &[u8]) -> (u32, Option<u64>) {
    let (mut at, mut flips, mut seq) = (0, 0, None);
    while let Some(h) = buf.get(at..at + 8) {
        let typ = u32::from_ne_bytes([h[0], h[1], h[2], h[3]]);
        let len = u32::from_ne_bytes([h[4], h[5], h[6], h[7]]) as usize;
        if len < 8 {
            break;
        }
        flips += (typ == 2) as u32;
        if let Some(s) = buf.get(at + 24..at + 32).filter(|_| typ == 3 && len >= 32) {
            seq = Some(u64::from_ne_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]));
        }
        at += len;
    }
    (flips, seq)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
    }

    // Break it catches: a step at every vblank (or every second) instead of every third, or a missed vblank that
    // stops the clock
    #[test]
    fn a_step_is_due_at_every_third_vblank() {
        let t0 = Instant::now();
        let mut p = Pacer::new(DIVISOR);
        let mut steps = Vec::new();
        for (i, seq) in (100..110).chain(112..114).enumerate() {
            let now = ms(t0, 10 * i as u64);
            p.vblank(seq, now);
            if p.due(now, t0, false) {
                steps.push(seq);
            }
        }
        assert_eq!(steps, [100, 103, 106, 109, 112]);
        assert_eq!(p.next(), Some(115));
    }

    // Break it catches: a step dropped while the panel or the helper is busy, or started before they are free
    #[test]
    fn a_due_step_is_held_while_busy_and_starts_once_free() {
        let t0 = Instant::now();
        let mut p = Pacer::new(DIVISOR);
        p.vblank(7, t0);
        assert!(!p.due(ms(t0, 1), t0, true));
        p.vblank(8, ms(t0, 10));
        assert!(!p.due(ms(t0, 12), t0, true) && p.held());
        assert!(p.due(ms(t0, 14), t0, false), "starts as soon as nothing is busy");
        assert!(!p.held() && !p.due(ms(t0, 15), t0, false), "once");
        assert_eq!(p.next(), Some(10), "the cadence stays on the vblank it was due at");
    }

    // Break it catches: a loop that stands still without vblank events, or keeps the timer once they come again
    #[test]
    fn without_vblank_events_for_50_ms_the_timer_runs() {
        let t0 = Instant::now();
        let mut p = Pacer::new(DIVISOR);
        assert!(p.on_timer(t0) && p.due(ms(t0, 34), t0, false), "the timer before the first event");
        assert!(!p.due(ms(t0, 30), t0, false));
        p.vblank(1, ms(t0, 40));
        assert!(p.due(ms(t0, 40), t0, false));
        assert!(!p.due(ms(t0, 89), ms(t0, 40), false) && p.wait(ms(t0, 89), ms(t0, 40)) == Duration::from_millis(1));
        assert!(p.due(ms(t0, 90), ms(t0, 40), true), "the timer, busy or not");
        assert_eq!(p.fallbacks, 1);
        assert_eq!(p.wait(ms(t0, 100), ms(t0, 90)), Duration::from_millis(23) + Duration::from_nanos(333_333));
        p.vblank(9, ms(t0, 101));
        assert!(!p.on_timer(ms(t0, 101)) && p.due(ms(t0, 101), ms(t0, 90), false), "back on the vblanks");
    }

    // Break it catches (draw-pipeline plan, step 3b): a next start projected from the wrong vblank (the last event
    // instead of the due one), a held step projected a whole step later instead of at the flip's vblank, or the
    // vblanks' projection kept once the timer runs
    #[test]
    fn the_next_start_is_projected_from_the_due_vblank() {
        let t0 = Instant::now();
        let v = Duration::from_micros(10_000);
        let mut p = Pacer::new(DIVISOR);
        assert_eq!(p.next_start(t0, t0, v), t0 + TIMER, "the timer before the first event");
        p.vblank(100, ms(t0, 1));
        assert_eq!(p.next_start(ms(t0, 1), t0, v), ms(t0, 11), "due and held: the step begins with the flip");
        assert!(p.due(ms(t0, 1), t0, false));
        assert_eq!(p.next_start(ms(t0, 1), ms(t0, 1), v), ms(t0, 31), "three vblanks after the due one");
        p.vblank(101, ms(t0, 11));
        assert_eq!(p.next_start(ms(t0, 11), ms(t0, 1), v), ms(t0, 31), "refreshed by each event");
        assert_eq!(p.next_start(ms(t0, 70), ms(t0, 1), v), ms(t0, 1) + TIMER, "no event for 50 ms: the timer");
        assert_eq!(vblank_of(97.4), Duration::from_nanos(10_266_940));
    }

    // Break it catches: a step not counted, a projection that counts a step, a period and a next start published
    // apart, a reader that waits for a write that does not finish (the writer preempted by the reader's real-time
    // thread), or one that sees a step with the next start of another (the snapshot read in parts while it is written)
    #[test]
    fn the_step_clock_publishes_whole_snapshots_and_never_waits() {
        let s: &'static Steps = Box::leak(Box::new(Steps::new()));
        assert_eq!(s.read(), Some(Snapshot { step: 0, next_ns: 0, period_ns: 33_333_333 }), "the timer, exactly");
        let t = epoch() + Duration::from_millis(5);
        s.clock(30_800_821, t);
        assert_eq!(s.read(), Some(Snapshot { step: 0, next_ns: 0, period_ns: 30_800_821 }), "no next before a step");
        s.started(30_800_821, t);
        s.clock(33_333_333, t + Duration::from_millis(2));
        let at = Snapshot { step: 1, next_ns: Steps::ns(t) + 2_000_000, period_ns: 33_333_333 };
        assert_eq!(s.read(), Some(at), "a clock change: period and next start together");
        s.stall(true);
        assert_eq!((s.read(), s.period_ns()), (None, 33_333_333), "a write in the way: no snapshot, the period whole");
        s.stall(false);
        assert_eq!(s.read(), Some(at));
        s.set_now(7);
        assert_eq!(s.now_ns(), 7);
        // one writer, one reader: every snapshot read is one that was written (next and period follow the step)
        let writer = std::thread::spawn(move || {
            for n in 3..20_000u64 {
                s.write(Snapshot { step: n, next_ns: n * 1000, period_ns: n * 7 });
            }
        });
        for _ in 0..20_000 {
            if let Some(r) = s.read() {
                assert!(r.step < 3 || (r.next_ns, r.period_ns) == (r.step * 1000, r.step * 7), "{:?}", r);
            }
        }
        writer.join().expect("the writer");
    }

    // Break it catches (review of #921): the loop publishing, on a due vblank, the start of the step after next while
    // the snapshot still names the step before (the projection written after the pacer took the due vblank, before the
    // step began), a step not counted, or a held step, the fall back to the timer and the way back breaking the pair.
    // The loop's order of main.rs: events, `look`, and `begin` when a step is due; a pass at every vblank.
    #[test]
    fn the_next_start_published_is_the_one_of_the_step_after_it() {
        let (t0, hz) = (Instant::now(), 97.4);
        let v = vblank_of(hz);
        let s: &'static Steps = Box::leak(Box::new(Steps::new()));
        let mut p = Pacer::new(DIVISOR);
        let (mut last, mut starts, mut seen) = (t0, Vec::new(), Vec::new());
        for k in 0..60u64 {
            let now = t0 + v * k as u32;
            // vblank events stop for ten vblanks (the timer after 50 ms) and come back; one flip still in work
            if !(31..41).contains(&k) {
                p.vblank(k, now);
            }
            if look(s, Some((&mut p, hz)), now, last, k == 9) {
                // between the due check and the step's start, as main.rs runs it: still the step before, and the
                // start of the step that is about to begin, not of the one after it
                seen.push(s.read().expect("one writer, no reader in its way"));
                last = now;
                begin(s, Some((&p, hz)), now);
                starts.push(Steps::ns(now));
            }
            let snap = s.read().expect("one writer, no reader in its way");
            assert_eq!(snap.step, starts.len() as u64, "every step counted, at {}", k);
            seen.push(snap);
        }
        assert!(starts.len() > 15, "{} steps", starts.len());
        for snap in seen.iter().filter(|x| x.step > 0) {
            let n = snap.step as usize;
            let (this, after_next) = (starts[n - 1], starts.get(n + 1).copied().unwrap_or(u64::MAX));
            assert!(this < snap.next_ns && snap.next_ns < after_next, "step {}: {:?} of {:?}", n, snap, starts);
            // on the steady vblanks the projection is the start itself; step 4, held for the flip at its due vblank,
            // is projected there until the flip holds it, then at the vblank after it (`the_next_start_is_projected`)
            if n < 8 && n != 3 {
                assert_eq!(snap.next_ns, starts[n], "step {}", n);
            }
        }
        assert_eq!(p.fallbacks, 1);
    }

    #[test]
    fn the_clock_is_flip_unless_timer() {
        assert_eq!(Clock::of(None), Clock::Flip);
        assert_eq!(Clock::of(Some("flip")), Clock::Flip);
        assert_eq!(Clock::of(Some("timer")), Clock::Timer);
    }

    // Break it catches: a vblank event taken for a flip (or lost), which would leave the flip's wait or the clock
    #[test]
    fn flip_and_vblank_events_are_told_apart() {
        let mut b = Vec::new();
        for (typ, tail) in [(2u32, [5u8; 24]), (3, [0; 24]), (3, [0; 24])] {
            b.extend(typ.to_ne_bytes());
            b.extend(32u32.to_ne_bytes());
            b.extend(tail);
        }
        b[64 + 24..64 + 32].copy_from_slice(&41u64.to_ne_bytes());
        b[32 + 24..32 + 32].copy_from_slice(&40u64.to_ne_bytes());
        assert_eq!(drm_events(&b), (1, Some(41)));
        assert_eq!(drm_events(&b[..32]), (1, None));
        assert_eq!(drm_events(&b[..40]), (1, None), "a cut event is no event");
    }
}
