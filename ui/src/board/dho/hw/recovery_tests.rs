// SPDX-License-Identifier: GPL-2.0-or-later
//! Fault injection at the real loop's bus and stream boundaries, on the simulator's clock.

use super::*;
use oos_hal::dho::{boot::Clock, bus::Bus, seq, sim};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::{cell::RefCell, io::Read, rc::Rc};

#[derive(Default)]
struct Fault {
    reads: usize,
    stall: usize,
    status: Option<u32>,
    writes: usize,
    trace: Vec<(u32, u32)>,
    la: bool,
    la_errors: usize,
    fail_la: bool,
    /// while set: the play never reports done, and each look at it runs this (a settings change during the wait)
    no_trigger: Option<Box<dyn Fn()>>,
    /// run once at the next C2H transfer (the screen acting while the thread reads)
    during_read: Option<Box<dyn FnOnce()>>,
}
struct Bar(sim::Bar, Rc<RefCell<Fault>>);
impl Bus for Bar {
    fn wr(&mut self, off: u32, v: u32) {
        {
            let mut f = self.1.borrow_mut();
            f.writes += 1;
            f.trace.push((off, v));
            if off == 0x4008 {
                f.la = v & (1 << 24) != 0;
            }
        }
        self.0.wr(off, v);
    }
    fn rd(&mut self, off: u32) -> u32 {
        let v = self.0.rd(off);
        if let (0x4080, Some(cut)) = (off, &self.1.borrow().no_trigger) {
            cut();
            return v & !oos_hal::dho::scu::PLAYINFO_DONE;
        }
        if off == 0x4034 {
            self.1.borrow().status.unwrap_or(v)
        } else {
            v
        }
    }
}
struct Stream(sim::Stream, Rc<RefCell<Fault>>);

thread_local! {
    /// the C2H transfers so far on this test's thread, and how many there were when a batch was fed (`Admit::feed`)
    static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FED_AT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut f = self.1.borrow_mut();
        f.reads += 1;
        READS.with(|r| r.set(f.reads));
        if f.fail_la && f.la {
            f.la_errors += 1;
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        if f.reads == f.stall {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let during = f.during_read.take();
        drop(f);
        if let Some(during) = during {
            during();
        }
        self.0.read(buf)
    }
}
struct Port;
impl Drop for Port {
    fn drop(&mut self) {
        plan::force_prearm(None);
        plan::force_flow(None);
    }
}
impl port::Port for Port {
    type Bus = Bar;
    type Stream = Stream;
    type Afe = oos_hal::dho::boot::sim::AfeStub;
    type Lines = oos_hal::dho::lines::Recorded;
    type Clock = sim::Time;
    type Gen = sim::Gen;
    fn open_gen(&mut self) -> std::io::Result<Self::Gen> {
        Err(std::io::ErrorKind::NotFound.into())
    }
}

fn fixture() -> (Loop<Port>, Rc<RefCell<Fault>>) {
    fixture_every(50_000_000_000)
}

/// `fixture` with a trigger every `period_fs`.
fn fixture_every(period_fs: i128) -> (Loop<Port>, Rc<RefCell<Fault>>) {
    plan::force_prearm(Some(false));
    crate::board::policy::compress::force(Some(false)); // raw batches: the intake these tests count, not the pairs
    let want = settings(&crate::model::Model::default(), false);
    let p = seq::State::handover(want.mask, None).configure(&want, None, None).unwrap().1;
    let scene = sim::Scene {
        volts: Box::new(|_, _| 0.0),
        la: None,
        first_fs: 1_000_000_000,
        period_fs: Some(period_fs),
        auto_fs: None,
        view: sim::View {
            cal: std::array::from_fn(|c| (want.ch[c].scale, want.ch[c].offset)),
            dot_fs: p.dot_fs as i128,
            pre: p.pre,
            post: p.post,
        },
    };
    let (_, bar, c2h, clock) = sim::unit(scene);
    let fault = Rc::new(RefCell::new(Fault::default()));
    let hw = port::Hw {
        bar: Bar(bar, fault.clone()),
        c2h: Stream(c2h, fault.clone()),
        clock,
        afe: None,
        lines: Default::default(),
        port: Port,
    };
    let out = std::sync::Arc::new(std::sync::Mutex::new(crate::board::Shared::default()));
    lock(&out).want = Some(want.clone());
    (Loop::new(hw, want.mask, false, "/nonexistent".into(), out), fault)
}

fn reader_enters_recovery(route: &str) {
    let _workers = crate::drawpipe::keep_out();
    let (mut l, f) = fixture();
    l.pass();
    let (s, p) = l.config.current.clone().unwrap();
    match route {
        "stop" | "final" => {
            let mut g = lock(&l.out);
            g.hold = true;
            if route == "stop" {
                l.armed.retained = Some((s.clone(), p, 0, 0));
                g.stop_view = Some((s.tdiv, 0.0));
            } else {
                let compressed = Settings { compress: 4, ..s };
                l.armed.retained = Some((compressed.clone(), p, 0, 0));
                l.batch.fresh = Some((compressed, p, 1, false, g.stamp, None));
                g.final_req = 1;
            }
        }
        "roll" => lock(&l.out).slow = Slow::Roll,
        "segments" => {
            let mut g = lock(&l.out);
            g.want.as_mut().unwrap().segments = Some(seq::Segments { n: 4, interval: 0.0 });
            g.seg.running = true;
            g.seg.run = 1;
        }
        _ => {}
    }
    let next = f.borrow().reads + 1;
    f.borrow_mut().stall = next;
    for _ in 0..20 {
        l.pass();
        if f.borrow().reads >= f.borrow().stall {
            break;
        }
    }
    assert!(f.borrow().reads >= f.borrow().stall, "{route}: no injected read");
    assert!(l.config.current.is_none(), "{route}: failed read kept its configuration");
    f.borrow_mut().status = Some(0);
    let reads = f.borrow().reads;
    l.pass();
    assert_eq!(f.borrow().reads, reads, "{route}: read again before STOPPED");
    if route == "roll" {
        assert!(f.borrow().trace.contains(&(0x11fc, 1000)), "roll failure must leave streaming mode");
        assert_eq!(l.state.sh.s4008 & ((1 << 17) | (1 << 22)), 0);
    }
}

macro_rules! reader_tests {
    ($($name:ident => $route:literal),*) => {$(
        #[test]
        fn $name() { reader_enters_recovery($route); }
    )*};
}
reader_tests!(batch_stall => "batch", stop_stall => "stop",
              final_stall => "final", roll_stall => "roll", segment_stall => "segments");

#[test]
fn recovery_reconfigures_when_stopped_never_appears() {
    let _workers = crate::drawpipe::keep_out();
    let (mut l, f) = fixture();
    f.borrow_mut().stall = 1;
    l.pass();
    let configs = l.config.configs;
    f.borrow_mut().status = Some(0);
    for _ in 0..10 {
        l.pass();
    }
    assert!(l.config.configs > configs, "a missing STOPPED must not block reconfiguration");
    assert!(l.config.current.is_some());
    assert!(f.borrow().reads > 1, "analog reads resume after bounded recovery");
}

#[test]
fn recovery_defers_capture_side_work_and_services_stop_during_link_backoff() {
    let _workers = crate::drawpipe::keep_out();
    let (mut l, f) = fixture();
    f.borrow_mut().stall = 1;
    l.pass();
    f.borrow_mut().status = Some(u32::MAX);
    l.pass();
    assert!(lock(&l.out).status.contains("link fault"));
    {
        let mut g = lock(&l.out);
        g.hold = true;
        g.final_req = 7;
        g.want = None;
        g.cal_req = Some((vec![0], true, false));
    }
    let writes = f.borrow().writes;
    for _ in 0..49 {
        let before = l.clock.now_us();
        l.pass();
        assert!(l.clock.now_us() - before <= 20_100, "recovery must yield in short steps");
        let g = lock(&l.out);
        assert_eq!(g.final_ack, 7, "STOP request service stays live");
        assert!(g.cal_req.is_some(), "calibration must wait during link backoff");
        assert_eq!(f.borrow().writes, writes, "no side work or configuration during backoff");
    }
    assert_eq!(f.borrow().reads, 1);
}

#[test]
fn persistent_la_timeouts_disable_la_after_three_and_keep_analog_frames() {
    let _workers = crate::drawpipe::keep_out();
    let (mut l, f) = fixture();
    lock(&l.out).want.as_mut().unwrap().la = Some(Default::default());
    f.borrow_mut().fail_la = true;
    for _ in 0..6 {
        l.pass();
    }
    assert_eq!(f.borrow().la_errors, 3);
    assert_eq!(l.batch.la_fails, 3);
    assert!(lock(&l.out).status.contains("LA read (3 of 3)"));
    let seq = l.n;
    let configs = l.config.configs;
    for _ in 0..4 {
        l.pass();
    }
    assert!(l.n > seq, "analog frames continue after optional LA is disabled");
    assert_eq!(l.config.configs, configs, "optional errors do not enter recovery");
    assert_eq!(f.borrow().la_errors, 3, "LA stays disabled until configuration changes");
}

#[test]
fn optional_compression_timeout_keeps_the_analog_batch() {
    let _workers = crate::drawpipe::keep_out();
    let (mut l, f) = fixture();
    lock(&l.out).want.as_mut().unwrap().compress = 4;
    f.borrow_mut().stall = 2;
    l.pass();
    assert_eq!(f.borrow().reads, 2, "mandatory analog read then optional raw re-read");
    assert!(l.config.current.is_some());
    assert!(lock(&l.out).status.contains("raw read of the newest frame"));
    let seq = l.n;
    assert!(seq > 0, "the failed optional read must retain the analog batch");
    l.pass();
    assert!(l.n > seq);
}

#[test]
fn segment_failure_keeps_completed_readings_and_the_last_shown_record() {
    let _workers = crate::drawpipe::keep_out();
    let (mut l, _) = fixture();
    l.pass();
    let kept = lock(&l.out).frame.clone();
    {
        let mut g = lock(&l.out);
        g.seg.phase = crate::board::SegPhase::Reading;
        g.seg.times = vec![Some(0.0), Some(0.1)];
        g.seg.read = 2;
        g.seg.shown = Some((1, kept.clone()));
        g.queue.push_back(kept.clone());
    }
    l.read_failed(seq::Error::Dma { kind: std::io::ErrorKind::TimedOut, detail: "segment read".into() });
    let g = lock(&l.out);
    assert_eq!(g.seg.times, vec![Some(0.0), Some(0.1)]);
    assert_eq!(g.seg.read, 2);
    assert_eq!(g.seg.phase, crate::board::SegPhase::Done);
    assert_eq!(g.seg.shown.as_ref().unwrap().1.seq, kept.seq);
    assert_eq!(g.queue.back().unwrap().seq, kept.seq);
}

#[test]
fn a_failed_stop_view_allows_reconfiguration_and_run_after_recovery() {
    let _workers = crate::drawpipe::keep_out();
    let (mut l, f) = fixture();
    let c = own_counters(&mut l);
    l.pass();
    let (s, p) = l.config.current.clone().unwrap();
    l.armed.retained = Some((s.clone(), p, 0, 0));
    {
        let mut g = lock(&l.out);
        g.hold = true;
        g.stop_view = Some((s.tdiv, 0.0));
    }
    let next = f.borrow().reads + 1;
    f.borrow_mut().stall = next;
    l.pass();
    assert!(l.config.current.is_none());
    assert!(lock(&l.out).stop_view.is_none());
    assert_eq!(counts(c, &l)[4], 0, "a failed read again of a held record is no lost capture");
    let seq = l.n;
    let configs = l.config.configs;
    {
        let mut g = lock(&l.out);
        g.stop_view = Some((s.tdiv, 0.0));
    }
    for _ in 0..12 {
        l.pass();
    }
    assert!(l.config.configs > configs, "a held, republished view cannot block recovery");
    let before = l.clock.now_us();
    l.pass();
    assert!(l.clock.now_us() > before, "STOP reaches the hold path after reconfiguration");
    assert_eq!(l.n, seq, "STOP cannot acquire a replacement capture");
    {
        let mut g = lock(&l.out);
        g.hold = false;
        // Even a view republished before the UI observes recovery cannot stall the worker.
        g.stop_view = Some((s.tdiv, 0.0));
    }
    for _ in 0..12 {
        l.pass();
    }
    assert!(l.config.configs > configs);
    assert!(l.n > seq, "normal acquisition resumes after abandoning the failed view");
    let seq = l.n;
    l.pass();
    assert!(l.n > seq, "a stale view cannot intercept subsequent RUN passes");
}

#[test]
fn segment_failure_keeps_stamps_completed_in_the_failing_pass() {
    for waveform in [false, true] {
        let _workers = crate::drawpipe::keep_out();
        let (mut l, f) = fixture();
        {
            let mut g = lock(&l.out);
            let s = g.want.as_mut().unwrap();
            s.segments = Some(seq::Segments { n: 4, interval: 0.0 });
            g.seg.running = true;
            g.seg.run = 1;
        }
        for _ in 0..20 {
            l.pass();
            if lock(&l.out).seg.phase == crate::board::SegPhase::Reading {
                break;
            }
        }
        assert_eq!(lock(&l.out).seg.phase, crate::board::SegPhase::Reading);
        let kept = lock(&l.out).frame.clone();
        let reads = f.borrow().reads;
        // Four single-stamp reads precede the batch waveform read.
        f.borrow_mut().stall = reads + if waveform { 5 } else { 3 };
        l.pass();
        let g = lock(&l.out);
        assert_eq!(f.borrow().reads, f.borrow().stall);
        assert_eq!(g.seg.phase, crate::board::SegPhase::Done);
        assert!(!g.seg.running);
        assert_eq!(g.seg.times.len(), if waveform { 4 } else { 2 });
        assert!(g.seg.times.iter().all(Option::is_some));
        assert!(g.seg.times.windows(2).all(|t| t[0].unwrap() < t[1].unwrap()));
        assert_eq!(g.seg.read, 0, "no waveform batch completed");
        assert_eq!(g.frame.seq, kept.seq);
        let times = g.seg.times.clone();
        let run = g.seg.run;
        drop(g);
        {
            // The UI can publish RUN and a segment view before observing Done.
            let mut g = lock(&l.out);
            g.seg.running = true;
            g.seg.want = Some(0);
        }
        for _ in 0..12 {
            l.pass();
        }
        {
            let g = lock(&l.out);
            assert_eq!(g.seg.times, times);
            assert_eq!(g.seg.phase, crate::board::SegPhase::Done);
            assert!(!g.seg.running);
            assert!(g.seg.want.is_none());
            assert_eq!(g.frame.seq, kept.seq);
        }
        {
            let mut g = lock(&l.out);
            g.seg.run = run + 1;
            g.seg.running = true;
        }
        l.pass();
        assert_eq!(lock(&l.out).seg.phase, crate::board::SegPhase::Recording);
        assert_eq!(lock(&l.out).seg.done_run, run + 1);
    }
}

#[test]
fn segment_failure_retires_its_generation_and_preserves_a_pending_restart() {
    let _workers = crate::drawpipe::keep_out();
    let (mut l, _) = fixture();
    {
        let mut g = lock(&l.out);
        g.want.as_mut().unwrap().segments = Some(seq::Segments { n: 4, interval: 0.0 });
        g.seg.running = true;
        g.seg.run = 1;
    }
    l.pass();
    assert_eq!(l.segrun.as_ref().unwrap().run, 1);
    // The UI publishes the next RUN while the old generation's transfer is still in progress.
    lock(&l.out).seg.run = 2;
    l.read_failed(seq::Error::Dma { kind: std::io::ErrorKind::TimedOut, detail: "segment read".into() });
    {
        let g = lock(&l.out);
        assert_eq!(g.seg.done_run, 1, "only the abandoned generation is retired");
        assert!(g.seg.running, "the pending restart must survive recovery");
        assert_eq!(g.seg.phase, crate::board::SegPhase::Done);
    }
    for _ in 0..12 {
        l.pass();
        if l.segrun.is_some() {
            break;
        }
    }
    assert_eq!(l.segrun.as_ref().unwrap().run, 2);
    assert_eq!(lock(&l.out).seg.phase, crate::board::SegPhase::Recording);
}

/// The loop's own counters (`BatchRun::counters`), which no other test adds to.
fn own_counters(l: &mut Loop<Port>) -> &'static crate::board::pipe::Counters {
    l.batch.counters = Box::leak(Box::default());
    l.batch.counters
}

/// `:SYSTem:PIPeline:COUNt?` of counters `c` and the loop's queue: acquired, used, dropped, in flight, unknown.
fn counts(c: &crate::board::pipe::Counters, l: &Loop<Port>) -> [u64; 5] {
    let a: Vec<u64> = c.answer(|| lock(&l.out).queued(), 0).split(',').map(|x| x.parse().unwrap()).collect();
    [a[0], a[1], a[2], a[9], a[10]]
}

// Break it catches: a failed batch read not counted as one capture of unknown extent, counted as frames, or the count
// keeping the loop from its recovery; the batch intake (`BatchRun::take`) leaving frames in no place.
#[test]
fn a_failed_capture_counts_one_unknown_and_still_recovers() {
    let _workers = crate::drawpipe::keep_out();
    let (mut l, f) = fixture();
    let c = own_counters(&mut l);
    l.pass();
    let [acquired, used, dropped, in_flight, unknown] = counts(c, &l);
    assert!(acquired > 0);
    assert_eq!((acquired, used, unknown), (dropped + in_flight, 0, 0));
    assert_eq!(c.intake.load(std::sync::atomic::Ordering::Relaxed), 0, "the batch left the thread's intake");
    let next = f.borrow().reads + 1;
    f.borrow_mut().stall = next;
    l.pass();
    assert_eq!(counts(c, &l)[4], 1, "one failed capture");
    assert_eq!(counts(c, &l)[0], acquired, "and no frames for it");
    assert!(l.config.current.is_none(), "recovery configures anew");
    for _ in 0..12 {
        l.pass();
    }
    assert!(counts(c, &l)[0] > acquired, "acquisition resumes after the recovery");
    assert_eq!(counts(c, &l)[4], 1);
}

// Break it catches (ADR 0088 decision 7): a batch the loop reads not timed as one READ and one INTK, its payload not
// the frames and bytes it read, or a failed read or a wait cut by new settings timed or counted as a read. The loop's
// own clocks, which no other test adds to.
#[test]
fn a_batch_read_laps_read_and_intake_and_adds_its_payload() {
    use crate::stages::Stage;
    let _workers = crate::drawpipe::keep_out();
    let (mut l, f) = fixture();
    let c = own_counters(&mut l);
    let k: &'static crate::stages::Clocks = Box::leak(Box::default());
    l.batch.clocks = k;
    // [READ wall, READ cpu, INTK wall, INTK cpu], and the payload of the reads
    let laps =
        || [k.wall(Stage::Read), k.cpu(Stage::Read), k.wall(Stage::Intake), k.cpu(Stage::Intake)].map(|t| t.count());
    let payload = || -> Vec<u64> {
        let a = k.answer();
        a.rsplit(';').next().unwrap().split(',').skip(1).map(|x| x.parse().unwrap()).collect()
    };
    l.pass();
    let (s, p) = l.config.current.clone().unwrap();
    let fb = seq::frame_bytes(&s, &p) as u64;
    let acquired = counts(c, &l)[0];
    assert!(acquired > 0);
    assert_eq!(laps(), [1; 4], "one read, one intake");
    assert_eq!(payload(), [1, acquired, acquired * fb], "the frames and bytes of the batch");
    assert_eq!(k.wall(Stage::Step).count(), 0, "the frame loop's stages are not the thread's");
    // a failed read: neither timed nor counted
    let next = f.borrow().reads + 1;
    f.borrow_mut().stall = next;
    l.pass();
    assert_eq!(counts(c, &l)[4], 1, "one failed capture");
    assert_eq!((laps(), payload()), ([1; 4], vec![1, acquired, acquired * fb]));
    for _ in 0..12 {
        l.pass();
    }
    // after the recovery every read is timed once and counted with its frames and bytes
    let (reads, frames) = (payload()[0], counts(c, &l)[0]);
    assert!(reads > 1 && laps() == [reads; 4] && payload() == [reads, frames, frames * fb], "{:?}", payload());
    // new settings while the wait for the trigger goes on: the wait is cut, neither timed nor counted
    let (out, stamp) = (l.out.clone(), lock(&l.out).stamp);
    f.borrow_mut().no_trigger = Some(Box::new(move || lock(&out).stamp = stamp + 1));
    l.pass();
    f.borrow_mut().no_trigger = None;
    assert_eq!(lock(&l.out).stamp, stamp + 1, "the wait was cut");
    assert_eq!((laps(), payload()), ([reads; 4], vec![reads, frames, frames * fb]));
    assert_eq!((counts(c, &l)[0], counts(c, &l)[4]), (frames, 1), "nothing acquired, nothing lost");
    // and the next read with the new settings is
    l.pass();
    let frames = counts(c, &l)[0];
    assert_eq!((laps(), payload()), ([reads + 1; 4], vec![reads + 1, frames, frames * fb]));
}

// Break it catches: frames the loop hands the deposit pipe (`BatchRun::take`, `Pipe::feed`) or its queue counted in
// no place or in two, read with the production answer. With no worker thread holding it, the fed batch ends at once,
// its frames unclaimed. The view admits the newest record (draw-pipeline plan, step 3c): it goes with its batch, and its
// copy queued for the screen's readers counts nothing.
#[test]
fn a_batch_fed_through_the_loop_balances_at_each_cut() {
    use crate::board::pipe::Cause;
    let (mut l, _) = fixture();
    let c = own_counters(&mut l);
    let pipe: &'static crate::drawpipe::Pipe = Box::leak(Box::new(crate::drawpipe::Pipe::start(0, false, c)));
    // Dots On: the pipe leaves the newest record to the screen's queue, the cut the second half counts (Auto admits it)
    pipe.set_view(Some(&crate::model::Model { dots: crate::model::Dots::On, ..Default::default() }), 970, 448);
    let _workers = crate::board::pipe::stand_in(pipe);
    l.pass();
    let [acquired, used, dropped, in_flight, _] = counts(c, &l);
    let causes = c.by_cause().0;
    assert!(causes[Cause::Unclaimed as usize] > 0, "the loop fed the pipe: {:?}", causes);
    assert_eq!((acquired, used, in_flight), (dropped, 0, 0), "the newest frame went with its batch");
    // the screen's step takes the queued copy, for its readers only
    let copy = {
        let mut g = lock(&l.out);
        let stamp = g.stamp;
        g.pop_current(stamp, c)
    };
    assert!(copy.is_some_and(|f| f.drawn), "the copy of a record the workers draw");
    let [acquired, used, dropped, in_flight, _] = counts(c, &l);
    assert_eq!((in_flight, acquired), (0, used + dropped));
}

// Break it catches: the failed display read of a segment already read back (`seg_step`'s `shown`) counted as a lost
// capture, or keeping the loop from its recovery.
#[test]
fn a_failed_display_read_of_a_segment_is_no_lost_capture() {
    let _workers = crate::drawpipe::keep_out();
    let (mut l, f) = fixture();
    let c = own_counters(&mut l);
    {
        let mut g = lock(&l.out);
        g.want.as_mut().unwrap().segments = Some(seq::Segments { n: 4, interval: 0.0 });
        (g.seg.running, g.seg.run) = (true, 1);
    }
    for _ in 0..40 {
        l.pass();
        if lock(&l.out).seg.phase == crate::board::SegPhase::Done {
            break;
        }
    }
    assert_eq!(lock(&l.out).seg.phase, crate::board::SegPhase::Done, "segments are read back");
    lock(&l.out).seg.want = Some(1);
    let next = f.borrow().reads + 1;
    f.borrow_mut().stall = next;
    l.pass();
    assert_eq!(f.borrow().reads, next, "the display read failed");
    assert!(lock(&l.out).seg.shown.is_none());
    assert_eq!(counts(c, &l)[4], 0, "a read again of a segment is no lost capture");
    assert!(l.config.current.is_none(), "recovery configures anew");
    for _ in 0..12 {
        l.pass();
    }
    assert!(l.config.current.is_some(), "the loop recovers");
    assert_eq!(counts(c, &l)[4], 0);
}

/// Workers that give no buffer back: the loop runs out of them (`Cause::NoBuffer`). They admit every newest record.
/// What they take ends unclaimed, as a pipe's batch that nobody draws.
struct Hoard(&'static crate::board::pipe::Counters);

impl crate::board::pipe::Workers for Hoard {
    fn accepting(&self) -> bool {
        true
    }
    fn admits_newest(&self, _: &crate::board::Frame) -> Option<u64> {
        Some(0)
    }
    fn take_buffer(&self) -> Option<Box<dyn std::any::Any + Send>> {
        None
    }
    fn feed(&self, f: crate::board::pipe::Feed) {
        let (c, n) = (self.0, f.frames.saturating_sub(f.first) as u64);
        crate::board::pipe::Counters::hand(&c.intake, &c.unclaimed, n);
        c.exclude_from(&c.unclaimed, crate::board::pipe::Cause::Unclaimed, n);
    }
    fn help(&self, _: &mut crate::board::pipe::Helper) -> bool {
        false
    }
    fn help_done(&self, _: &mut crate::board::pipe::Helper) {}
}

// Break it catches (draw-pipeline plan, step 3c: the queue route is gone): a batch the workers take, read while they
// hold every buffer (not funded: workers without a ledger), sent to the screen's queue to be drawn there over several
// steps, split from its newest, or its records counted twice or not at all on their way through `BatchRun::take`.
// Without a buffer to swap in the workers' share is left out for want of one, once; its newest goes to the screen,
// drawn there, and frames 0 and 1 are filtered as in any long batch; the intake returns to zero and the balance holds.
// The trigger is AC coupled, which the edge check cannot judge, and the workers admit the newest, so each batch has
// frames for them and asks for a buffer.
#[test]
fn a_batch_without_a_buffer_to_swap_leaves_the_workers_share_out() {
    use crate::board::pipe::Cause;
    let (mut l, _) = fixture();
    // 100 k points of one channel: a long batch of twenty frames (`plan::batch_plan`)
    let m = crate::model::Model {
        mdepth: crate::model::mdepths().iter().position(|d| d.1 == 100_000).unwrap(),
        trig_coup: crate::model::TrigCoup::Ac,
        ..Default::default()
    };
    lock(&l.out).want = Some(settings(&m, false));
    let c = own_counters(&mut l);
    let _workers = crate::board::pipe::stand_in(Box::leak(Box::new(Hoard(c))));
    for _ in 0..12 {
        let (before, fed) = (counts(c, &l)[0], c.by_cause().0[Cause::Unclaimed as usize]);
        let (nobuf, filtered) = (c.by_cause().0[Cause::NoBuffer as usize], c.by_cause().0[Cause::Filtered as usize]);
        l.pass();
        let [acquired, used, dropped, in_flight, _] = counts(c, &l);
        assert_eq!((c.intake.load(std::sync::atomic::Ordering::Relaxed), used), (0, 0));
        assert_eq!(acquired, dropped + in_flight, "{:?}", c.by_cause());
        if acquired > before && c.by_cause().0[Cause::Unclaimed as usize] == fed {
            // read and not fed: frames 0 and 1 filtered, the newest queued, the rest left out once for want of a buffer
            let read = acquired - before;
            let nobuf = c.by_cause().0[Cause::NoBuffer as usize] - nobuf;
            let filtered = c.by_cause().0[Cause::Filtered as usize] - filtered;
            assert!(read > 4, "a long batch: {}", read);
            assert_eq!((filtered, nobuf), (2, read - 3), "{:?}", c.by_cause());
            assert!(lock(&l.out).queue.back().is_some_and(|f| !f.drawn), "its newest queued, drawn by the screen");
            return;
        }
        assert_eq!(c.by_cause().0[Cause::NoBuffer as usize], nobuf, "fed: no record left out for want of a buffer");
    }
    panic!("the workers' buffers never ran out: {:?}", c.by_cause());
}

/// Workers that count what the loop asks of them: the batches fed and the buffers asked for. They admit every newest
/// record offered.
#[derive(Default)]
struct Tally {
    fed: AtomicUsize,
    asked: AtomicUsize,
}

impl crate::board::pipe::Workers for Tally {
    fn accepting(&self) -> bool {
        true
    }
    fn admits_newest(&self, _: &crate::board::Frame) -> Option<u64> {
        Some(0)
    }
    fn take_buffer(&self) -> Option<Box<dyn std::any::Any + Send>> {
        self.asked.fetch_add(1, Relaxed);
        None
    }
    fn feed(&self, _: crate::board::pipe::Feed) {
        self.fed.fetch_add(1, Relaxed);
    }
    fn help(&self, _: &mut crate::board::pipe::Helper) -> bool {
        false
    }
    fn help_done(&self, _: &mut crate::board::pipe::Helper) {}
}

// Break it catches: the unit readings of a batch (trigger lamp, mask and zone units) published without the stamp of
// the settings it was read under, so the UI cannot tell them from the readings of its current settings.
#[test]
fn a_batch_publishes_its_readings_with_its_stamp() {
    let _workers = crate::drawpipe::keep_out();
    let (mut l, f) = fixture();
    lock(&l.out).stamp = 7;
    // the UI moves to stamp 8 while the batch of stamp 7 is read: its readings still carry 7
    let out = l.out.clone();
    f.borrow_mut().during_read = Some(Box::new(move || lock(&out).stamp = 8));
    for _ in 0..3 {
        if lock(&l.out).trig_fired.is_some() {
            break;
        }
        l.pass();
    }
    let read = l.batch.fresh.as_ref().map(|f| f.4);
    let g = lock(&l.out);
    assert!(f.borrow().during_read.is_none(), "the batch was read");
    assert_eq!((read, g.readings_stamp, g.stamp), (Some(7), 7, 8), "the readings carry the batch's stamp");
    assert!(g.trig_fired.is_some(), "the trigger status read");
}

// Break it catches: a batch of two whose frame 0 and frame 1 are both off the trigger point (the flat signal of the
// fixture never crosses the level) still fed to the workers with an empty range: its buffer swapped for one of theirs,
// its reservation lent and every worker woken for nothing; its frames counted otherwise than as filtered, or the
// intake not back at zero.
#[test]
fn a_batch_with_nothing_for_the_workers_is_not_fed() {
    use crate::board::pipe::Cause;
    let (mut l, _) = fixture();
    // 1 M points of one channel: two frames fill a read (`plan::batch_plan`)
    let m = crate::model::Model {
        mdepth: crate::model::mdepths().iter().position(|d| d.1 == 1_000_000).unwrap(),
        ..Default::default()
    };
    lock(&l.out).want = Some(settings(&m, false));
    let c = own_counters(&mut l);
    let w: &'static Tally = Box::leak(Box::default());
    let _workers = crate::board::pipe::stand_in(w);
    for _ in 0..6 {
        l.pass();
        let [acquired, used, dropped, in_flight, _] = counts(c, &l);
        assert_eq!((c.intake.load(Relaxed), used, in_flight), (0, 0, 0));
        assert_eq!((acquired, c.by_cause().0[Cause::Filtered as usize]), (dropped, dropped), "{:?}", c.by_cause());
    }
    let acquired = counts(c, &l)[0];
    assert!(acquired >= 6 && acquired.is_multiple_of(2), "batches of two read: {}", acquired);
    assert_eq!((w.fed.load(Relaxed), w.asked.load(Relaxed)), (0, 0), "never fed, no buffer asked for");
}

// Break it catches: a hardware average batch of two frames off the trigger point (the fixture's flat signal never
// crosses the level) left out by the checks of frame 0 and frame 1, which are off in average mode (`f0_drop`): the
// average publishes no frame, or goes to the workers. The batch shows its newest frame, the other is not taken.
#[test]
fn hardware_average_publishes_a_batch_of_two_frames_off_the_trigger_point() {
    use crate::board::pipe::Cause;
    // a trigger every 20 ms: the fill (25 ms after the first) ends with two
    let (mut l, _) = fixture_every(20_000_000_000_000);
    let m = crate::model::Model { acq: crate::model::AcqMode::Average, avg_hw: true, ..Default::default() };
    lock(&l.out).want = Some(settings(&m, false));
    let c = own_counters(&mut l);
    let w: &'static Tally = Box::leak(Box::default());
    let _workers = crate::board::pipe::stand_in(w);
    for n in 1..=4 {
        l.pass();
        assert!(l.config.avg.is_some(), "hardware average configured");
        assert_eq!(l.batch.fresh.as_ref().map(|f| f.2), Some(2), "a batch of two frames");
        let g = lock(&l.out);
        assert_eq!(g.queue.iter().filter(|f| f.hw_avg).count(), n, "each batch publishes its average");
        assert_eq!(c.by_cause().0[Cause::Filtered as usize], 0, "no frame left out by the edge checks");
        assert_eq!(c.by_cause().0[Cause::NotTaken as usize], n as u64, "the older frame of each batch not taken");
    }
    assert_eq!((w.fed.load(Relaxed), w.asked.load(Relaxed)), (0, 0), "an average is not for the workers");
}

/// What `passes` passes of the loop leave on the same simulated unit, with accepting workers (`Tally`) or with none
/// (`keep_out`): the pipeline counts, the losses by cause, the batch's number for its newest record, and each queued
/// record's number and whether it is a hardware average. The workers' fed and asked counts are returned apart.
fn route_snapshot(m: &crate::model::Model, period_fs: i128, passes: usize, workers: bool) -> (String, (usize, usize)) {
    let (mut l, _) = fixture_every(period_fs);
    lock(&l.out).want = Some(settings(m, false));
    let c = own_counters(&mut l);
    let w: &'static Tally = Box::leak(Box::default());
    let (_in, _out) =
        if workers { (Some(crate::board::pipe::stand_in(w)), None) } else { (None, Some(crate::drawpipe::keep_out())) };
    for _ in 0..passes {
        l.pass();
    }
    assert_eq!(c.intake.load(Relaxed), 0, "every batch left the thread's intake");
    let queue: Vec<(u64, bool)> = lock(&l.out).queue.iter().map(|f| (f.seq, f.hw_avg)).collect();
    let newest = l.batch.fresh.as_ref().map(|f| (f.2, f.5));
    let seen =
        format!("counts {:?}, causes {:?}, batch {:?}, queue {:?}", counts(c, &l), c.by_cause().0, newest, queue);
    (seen, (w.fed.load(Relaxed), w.asked.load(Relaxed)))
}

// Break it catches: the two routes of a batch disagreeing on the same bytes. A batch of two
// whose frame 1 is off the trigger point leaves the workers nothing; with accepting workers it must end exactly as
// without them: the same frames filtered, the same newest record number, nothing fed and no buffer asked for. A
// hardware average of two frames off the trigger point is published whole on both routes, never to the workers.
#[test]
fn a_batch_with_nothing_for_the_workers_ends_as_without_workers() {
    let mdepth = crate::model::mdepths().iter().position(|d| d.1 == 1_000_000).unwrap();
    let off_edge = crate::model::Model { mdepth, ..Default::default() };
    let average = crate::model::Model { acq: crate::model::AcqMode::Average, avg_hw: true, ..Default::default() };
    // 1 M points: two frames fill a read (`plan::batch_plan`); a trigger every 20 ms: the average's fill ends with two
    for (name, m, period_fs) in [("off the edge", off_edge, 50_000_000_000), ("average", average, 20_000_000_000_000)] {
        let (with, (fed, asked)) = route_snapshot(&m, period_fs, 4, true);
        let (without, _) = route_snapshot(&m, period_fs, 4, false);
        assert_eq!(with, without, "{}: the same batches with workers and without", name);
        assert_eq!((fed, asked), (0, 0), "{}: never fed, no buffer asked for", name);
    }
}

/// Workers that take every batch and give no buffer back (what they take ends unclaimed), and admit its newest record
/// or not (`admits_newest`) under the generation of their view, which changes with every batch they take: the screen's
/// view moved between the admission and the queueing. They keep every answer and the batches' `Feed::newest`.
struct Admit {
    c: &'static crate::board::pipe::Counters,
    admit: bool,
    gen: std::sync::atomic::AtomicU64,
    asked: std::sync::Mutex<Vec<Option<u64>>>,
    fed: std::sync::Mutex<Vec<Option<(usize, u64)>>>,
}

impl crate::board::pipe::Workers for Admit {
    fn accepting(&self) -> bool {
        true
    }
    fn admits_newest(&self, _: &crate::board::Frame) -> Option<u64> {
        let g = self.admit.then(|| self.gen.load(std::sync::atomic::Ordering::Relaxed));
        self.asked.lock().unwrap().push(g);
        g
    }
    fn take_buffer(&self) -> Option<Box<dyn std::any::Any + Send>> {
        None
    }
    fn feed(&self, f: crate::board::pipe::Feed) {
        FED_AT.with(|a| a.set(Some(READS.with(|r| r.get()))));
        self.fed.lock().unwrap().push(f.newest);
        self.gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Hoard(self.c).feed(f)
    }
    fn help(&self, _: &mut crate::board::pipe::Helper) -> bool {
        false
    }
    fn help_done(&self, _: &mut crate::board::pipe::Helper) {}
}

// Break it catches (draw-pipeline plan, step 2a; review of #854): the newest record of a fed batch marked drawn where
// the workers do not admit it, or not where they do; an admission asked after the feed or again at the queueing, so
// the mark follows a later view than the one the batch carries to the workers; the batch without the generation and
// place of its admitted newest record; the number the batch gave its newest record not kept for a STOP's read again.
#[test]
fn the_admitted_newest_of_a_fed_batch_is_marked_and_its_number_kept() {
    for admit in [true, false] {
        let (mut l, _) = fixture();
        let c = own_counters(&mut l);
        let w: &'static Admit =
            Box::leak(Box::new(Admit { c, admit, gen: 7.into(), asked: Default::default(), fed: Default::default() }));
        let _workers = crate::board::pipe::stand_in(w);
        l.pass();
        assert!(c.by_cause().0[crate::board::pipe::Cause::Unclaimed as usize] > 0, "the loop fed the workers");
        let g = lock(&l.out);
        let newest = g.queue.back().expect("the newest frame queued");
        assert_eq!((g.queue.len(), newest.drawn, newest.reread, newest.origin), (1, admit, false, None));
        assert_eq!(l.batch.fresh.as_ref().and_then(|f| f.5), Some(newest.seq), "the newest's number kept");
        // asked once, before the feed: the batch carries the generation of that answer, not the view after it
        let (asked, fed) = (w.asked.lock().unwrap().clone(), w.fed.lock().unwrap().clone());
        let (gen, place) = (admit.then_some(7), fed.first().copied().flatten().map(|n| n.0));
        assert_eq!((asked, fed.len(), fed.first().copied().flatten().map(|n| n.1)), (vec![gen], 1, gen));
        assert_eq!(w.gen.load(std::sync::atomic::Ordering::Relaxed), 8, "the view moved before the queueing");
        // the batch's newest frame: the last of the read, one past the frames the workers take
        let frames = l.batch.fresh.as_ref().map(|f| f.2 as usize);
        assert_eq!(place, frames.filter(|_| admit).map(|n| n - 1));
    }
    // no workers: decoded on the thread, nothing marked, the newest's number kept all the same
    let _workers = crate::drawpipe::keep_out();
    let (mut l, _) = fixture();
    l.pass();
    let g = lock(&l.out);
    assert!(!g.queue.is_empty() && g.queue.iter().all(|f| !f.drawn));
    assert_eq!(l.batch.fresh.as_ref().and_then(|f| f.5), g.queue.back().map(|f| f.seq));
}

// Break it catches (draw-pipeline plan, step 3c): the newest record of a live-compressed batch, whose raw read stands
// for it as the screen's record, left out of its batch for the screen to draw ahead of the others (the early-newest
// route), or its raw read no longer the record queued for the screen's readers. And (#998) the raw read and its decode
// before the batch goes to the workers: some 2 ms every fifth of a second that made a step's batch late (Dots Auto on
// the DHO924S: 16 % of the steps late).
#[test]
fn a_compressed_batch_takes_its_newest_and_the_raw_read_stays_the_record() {
    let (mut l, f) = fixture();
    // `acq.flow = off` (ADR 0122; `Port` sets it back): the raw read after the feed, nothing armed ahead; with it on
    // the read takes its bytes before the prearm (`liverun::flow::compressed_batches_armed_ahead_keep_the_stop_exact`)
    plan::force_flow(Some(false));
    let c = own_counters(&mut l);
    lock(&l.out).want.as_mut().unwrap().compress = 4;
    let w: &'static Admit = Box::leak(Box::new(Admit {
        c,
        admit: true,
        gen: 3.into(),
        asked: Default::default(),
        fed: Default::default(),
    }));
    let _workers = crate::board::pipe::stand_in(w);
    l.pass();
    assert_eq!(f.borrow().reads, 2, "the batch, then its newest frame raw");
    assert_eq!(FED_AT.with(|a| a.get()), Some(1), "fed after the batch's read, before the raw read");
    assert!(l.batch.fresh.as_ref().is_some_and(|f| f.3), "the batch as read: its newest read raw");
    let frames = l.batch.fresh.as_ref().map_or(0, |f| f.2 as usize);
    assert!(frames > 1, "a batch for the workers");
    assert_eq!(w.fed.lock().unwrap().clone(), vec![Some((frames - 1, 3))], "the newest in the workers' range");
    let g = lock(&l.out);
    let newest = g.queue.back().expect("the newest frame queued");
    assert!(newest.drawn && !newest.envelope, "the raw read, not the pairs, marked as drawn by the workers");
}

// Break it catches (`acq.flow`, ADR 0121; review of #1142): a raw read of the newest frame that failed before the
// prearm taken as done, so the next batch of the live compression is armed ahead over the ring it was to read, and a
// STOP after it no longer reads that record raw; or a batch not armed ahead where the read did not fail.
#[test]
fn with_flow_a_failed_raw_read_arms_nothing_over_its_ring() {
    // with the deposit workers the raw read comes before the prearm, without them in the intake before it (`reads`)
    for (workers, fail) in [(true, false), (true, true), (false, false), (false, true)] {
        let what = format!("workers {}, fail {}", workers, fail);
        let (mut l, f) = fixture();
        let c = own_counters(&mut l);
        plan::force_prearm(Some(true));
        plan::force_flow(Some(true));
        crate::board::policy::compress::force(Some(true));
        lock(&l.out).want.as_mut().unwrap().compress = 4;
        let w: &'static Admit = Box::leak(Box::new(Admit {
            c,
            admit: true,
            gen: 3.into(),
            asked: Default::default(),
            fed: Default::default(),
        }));
        let _workers = workers.then(|| crate::board::pipe::stand_in(w));
        let _out = (!workers).then(crate::drawpipe::keep_out);
        // the batch is the first transfer, the raw read of its newest frame (due at once) the second
        f.borrow_mut().stall = if fail { 2 } else { 0 };
        l.pass();
        assert_eq!(f.borrow().reads, 2, "{}: the batch and the raw read", what);
        assert_eq!(l.armed.is_some(), !fail, "{}: the next batch armed ahead only after a raw read", what);
        if !fail {
            continue;
        }
        // STOP: the newest frame read raw from the ring the failed read left
        {
            let mut g = lock(&l.out);
            (g.hold, g.final_req) = (true, 1);
            g.queue.clear();
        }
        l.pass();
        let g = lock(&l.out);
        assert_eq!(g.final_ack, 1, "{}: the STOP answered", what);
        let raw = g.queue.back().expect("the newest frame read again");
        assert!(raw.reread && !raw.envelope, "{}: read raw again from the ring at the STOP", what);
    }
    crate::board::policy::compress::force(None);
}

// Break it catches (draw-pipeline plan, step 2a): the workers' range leaving out the newest record they admitted, or
// taking it when they did not; its queued copy counted a second time, in flight in the queue or as left out there.
#[test]
fn the_workers_take_the_newest_record_they_admit_and_count_it_once() {
    let mut unclaimed = Vec::new();
    for admit in [true, false] {
        let (mut l, _) = fixture();
        let c = own_counters(&mut l);
        let w: &'static Admit =
            Box::leak(Box::new(Admit { c, admit, gen: 1.into(), asked: Default::default(), fed: Default::default() }));
        let _workers = crate::board::pipe::stand_in(w);
        l.pass();
        let [acquired, used, dropped, in_flight, _] = counts(c, &l);
        let count = l.batch.fresh.as_ref().map_or(0, |f| f.2 as u64);
        assert_eq!((acquired, used, in_flight), (count, 0, u64::from(!admit)), "admit {}", admit);
        assert_eq!(acquired, used + dropped + in_flight, "admit {}", admit);
        unclaimed.push(c.by_cause().0[crate::board::pipe::Cause::Unclaimed as usize]);
    }
    assert_eq!(unclaimed[0], unclaimed[1] + 1, "the admitted newest in the workers' range");
}

// Break it catches (draw-pipeline plan, step 2a): STOP's read again of the newest record losing the number its batch
// gave it, taking that number as its own (raw data and caches go by the read's own), or inventing one where the batch
// gave none.
#[test]
fn a_stop_read_again_carries_the_number_of_its_record_when_known() {
    let _workers = crate::drawpipe::keep_out();
    for known in [true, false] {
        let (mut l, _) = fixture();
        l.pass();
        let origin = l.batch.fresh.as_ref().and_then(|f| f.5).filter(|_| known);
        assert_eq!(origin.is_some(), known, "the batch kept its newest's number");
        let (s, p) = l.config.current.clone().unwrap();
        {
            // the hold reads the newest frame of a compressed batch once more raw (`final_replay`)
            let mut g = lock(&l.out);
            g.hold = true;
            let compressed = Settings { compress: 4, ..s };
            l.armed.retained = Some((compressed.clone(), p, 0, 0));
            l.batch.fresh = Some((compressed, p, 1, false, g.stamp, origin));
            g.final_req = 1;
            g.queue.clear();
        }
        l.pass();
        let g = lock(&l.out);
        let f = g.queue.back().expect("the frame read again");
        assert!(f.reread && !f.drawn);
        assert_eq!(f.origin, origin);
        assert!(origin.is_none_or(|o| f.seq > o), "its own number for its data: {} after {:?}", f.seq, origin);
    }
}

// Break it catches: the stop pulse of a trigger wait the STOP cut (a SINGLE or Normal without a trigger) not counted
// as the STOP's, so a STOP that the FSM confirmed reads as one with nothing armed
#[test]
fn a_stop_that_cuts_a_trigger_wait_is_observed() {
    use crate::board::policy::capture::Stop;
    let _workers = crate::drawpipe::keep_out();
    let (mut l, f) = fixture();
    l.pass();
    let out = l.out.clone();
    f.borrow_mut().no_trigger = Some(Box::new(move || {
        let mut g = lock(&out);
        (g.hold, g.final_req) = (true, 1);
    }));
    l.pass();
    f.borrow_mut().no_trigger = None;
    assert!(lock(&l.out).hold, "the STOP came during the wait");
    assert_eq!(l.stop.stop_seen(), Stop::Observed, "the cut wait's stop pulse is the STOP's");
    l.pass();
    assert_eq!(l.stop.stop_seen(), Stop::Observed, "the hold with nothing left to stop keeps it");
    assert_eq!(lock(&l.out).final_ack, 1);
}

// Break it catches (frames 0 and 1 of a long batch left out unseen and not read, `seq::unread_lead`): on the thread's
// own decode path (no deposit workers) the frames after them numbered from the first frame of the buffer, so the newest
// record's number is no longer the count of the frames the batch recorded and a STOP's read again names another; or the
// two frames not read dropped from the count, or counted left out twice.
#[test]
fn a_long_batch_decoded_on_the_thread_counts_and_numbers_the_frames_it_did_not_read() {
    plan::force_read_lead(Some(true));
    // with the rule of #5 for every long batch (`acq.frame0 = drop`): the checks of ADR 0118 read frames 0 and 1
    plan::force_frame0_steady(Some(false));
    let _workers = crate::drawpipe::keep_out();
    let (mut l, _) = fixture();
    let c = own_counters(&mut l);
    l.pass();
    let fresh = l.batch.fresh.clone().expect("a batch read");
    let count = fresh.2 as u64;
    let lead = seq::UNREAD_LEAD as u64;
    assert!(count > seq::UNREAD_OVER as u64, "a long batch");
    let [acquired, _used, dropped, in_flight, unknown] = counts(c, &l);
    assert_eq!(acquired, count, "every frame recorded is acquired, read or not");
    assert_eq!((dropped, in_flight, unknown), (lead, count - lead, 0), "frames 0 and 1 left out once");
    assert_eq!(fresh.5, Some(count), "the newest record's number is the count of the frames recorded");
    let g = lock(&l.out);
    let numbers: Vec<u64> = g.queue.iter().map(|f| f.seq).collect();
    assert_eq!(numbers, (lead + 1..=count).collect::<Vec<_>>(), "the frames after them keep their numbers");
    plan::force_read_lead(None);
    plan::force_frame0_steady(None);
}
