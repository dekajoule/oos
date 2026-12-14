// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

#[test]
fn buckets_cover_every_time_without_a_gap() {
    // each bucket starts one after the top of the one before it
    for i in 1..BUCKETS - 4 {
        assert_eq!(bucket(top(i - 1) + 1), i, "bucket {}", i);
        assert_eq!(bucket(top(i)), i, "top of bucket {}", i);
    }
    assert_eq!(bucket(u64::MAX), 251);
    assert_eq!(top(251), u64::MAX);
    assert_eq!(top(BUCKETS - 1), u64::MAX);
    // a quarter of a power of two: 1000 ns lies in 896..1023
    assert_eq!((top(bucket(1000) - 1) + 1, top(bucket(1000))), (896, 1023));
}

#[test]
fn a_percentile_is_never_below_the_true_one_and_at_most_a_quarter_above() {
    let t = Tail::new();
    assert_eq!(t.quantile(0.5), None);
    // 98 fast steps of 1 ms, two of 40 ms: the median is fast, the 99th percentile is the stutter
    for _ in 0..98 {
        t.add(1_000_000);
    }
    t.add(40_000_000);
    t.add(40_000_000);
    assert_eq!(t.count(), 100);
    let (p50, p99) = (t.quantile(0.5).unwrap(), t.quantile(0.99).unwrap());
    assert!((1_000_000..=1_250_000).contains(&p50), "{}", p50);
    assert!((40_000_000..=50_000_000).contains(&p99), "{}", p99);
    // one time: every percentile is its bucket
    let one = Tail::new();
    one.add(3);
    assert_eq!((one.quantile(0.0), one.quantile(1.0)), (Some(3), Some(3)));
}

#[test]
fn the_answer_names_every_stage_and_marks_unknown_times() {
    // a set of clocks of its own: the program's are written by the code the other tests run
    let a = Clocks::new().answer();
    let parts: Vec<&str> = a.split(';').collect();
    assert_eq!(parts.len(), Stage::ALL.len() + 1);
    for (p, s) in parts.iter().zip(Stage::ALL) {
        let f: Vec<&str> = p.split(',').collect();
        assert_eq!(f, [s.name(), "0", "9.9E37", "9.9E37", "9.9E37", "9.9E37"], "{}", p);
    }
    // the acquisition thread's stages after the frame loop's, then the payload of its reads
    let names: Vec<&str> = Stage::ALL.iter().map(|s| s.name()).collect();
    assert_eq!(names, ["STEP", "REND", "PRES", "SHOW", "READ", "INTK"]);
    assert_eq!(parts[Stage::ALL.len()], "PAYL,0,0,0");
}

#[test]
fn a_lap_times_the_stage_since_the_mark() {
    let c = Clocks::new();
    let mut m = Mark::now();
    m.lap_in(Stage::Present, &c);
    m.lap_in(Stage::Present, &c);
    assert_eq!(c.wall(Stage::Present).count(), 2);
    assert_eq!(c.cpu(Stage::Present).count(), 2, "Linux and macOS have the thread's CPU clock");
    assert_eq!(c.wall(Stage::Step).count(), 0, "only the stage lapped");
}

#[test]
fn the_thread_cpu_clock_counts_only_its_own_threads_work() {
    // a worker waits, blocked, while this thread works: a thread clock moves for this thread by the work, for the
    // worker by little more than its waking; a process clock or a wall clock would move the worker's by the work too
    let spin = |n: u64| (0..n).fold(0u64, |a, i| std::hint::black_box(a.wrapping_add(i * i)));
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (ready, started) = std::sync::mpsc::channel::<u64>();
    let worker = std::thread::spawn(move || {
        ready.send(thread_cpu_ns().unwrap()).unwrap();
        wait.recv().unwrap();
        thread_cpu_ns().unwrap()
    });
    let w0 = started.recv().unwrap();
    let t0 = thread_cpu_ns().unwrap();
    std::hint::black_box(spin(20_000_000));
    let t1 = thread_cpu_ns().unwrap();
    go.send(()).unwrap();
    let w1 = worker.join().unwrap();
    assert!(t1 >= t0 && w1 >= w0, "a thread clock never goes back");
    let (mine, theirs) = (t1 - t0, w1 - w0);
    assert!(mine > 0, "work moves the clock of its own thread");
    assert!(theirs < mine, "the waiting worker's clock did not count this thread's work: {} vs {}", theirs, mine);
}

#[test]
fn the_answer_gives_wall_then_cpu_percentiles_per_stage() {
    let c = Clocks::new();
    // the step: wall 1 ms with a 40 ms stutter over 100 laps, CPU 0.5 ms with a 3 ms one over 50 (a count of its
    // own, so the answer's count shows which tail it comes from); the others not timed
    for _ in 0..98 {
        c.wall(Stage::Step).add(1_000_000);
    }
    for _ in 0..2 {
        c.wall(Stage::Step).add(40_000_000);
    }
    for _ in 0..49 {
        c.cpu(Stage::Step).add(500_000);
    }
    c.cpu(Stage::Step).add(3_000_000);
    let a = c.answer();
    let step: Vec<&str> = a.split(';').next().unwrap().split(',').collect();
    let at = |i: usize| step[i].parse::<f64>().unwrap();
    assert_eq!((step[0], step[1]), ("STEP", "100"));
    assert!((1.0e-3..=1.25e-3).contains(&at(2)) && (40e-3..=50e-3).contains(&at(3)), "{}", a);
    assert!((0.5e-3..=0.625e-3).contains(&at(4)) && (3e-3..=3.75e-3).contains(&at(5)), "{}", a);
    assert_eq!(step.len(), 6, "{}", a);
    assert!(a.contains(";REND,0,9.9E37,9.9E37,9.9E37,9.9E37;"), "{}", a);
}

#[test]
fn the_batch_reads_give_their_cadence_and_payload() {
    // injected: 100 reads of 10 us/div batches, read in 2 ms (four of them waited 8 ms for the trigger), taken in in
    // 0.5 ms, 26 frames of 2 kB each; then one deep read of one frame of 2 MB
    let c = Clocks::new();
    for i in 0..100 {
        c.wall(Stage::Read).add(if i % 25 == 0 { 8_000_000 } else { 2_000_000 });
        c.cpu(Stage::Read).add(300_000);
        c.wall(Stage::Intake).add(500_000);
        c.cpu(Stage::Intake).add(450_000);
        c.payload().add(26, 26 * 2048);
    }
    c.payload().add(1, 2 << 20);
    let a = c.answer();
    let parts: Vec<&str> = a.split(';').collect();
    let field = |name: &str, i: usize| {
        let p = parts.iter().find(|p| p.starts_with(name)).unwrap();
        p.split(',').nth(i).unwrap().parse::<f64>().unwrap()
    };
    assert_eq!(field("READ", 1), 100.0, "{}", a);
    assert!((2e-3..=2.5e-3).contains(&field("READ", 2)) && (8e-3..=10e-3).contains(&field("READ", 3)), "{}", a);
    assert!((0.3e-3..=0.375e-3).contains(&field("READ", 4)), "{}", a);
    assert!((0.5e-3..=0.625e-3).contains(&field("INTK", 2)), "{}", a);
    assert!((0.45e-3..=0.5625e-3).contains(&field("INTK", 5)), "{}", a);
    // exact counts: over an interval, reads per second, frames per read and bytes per second follow from differences
    assert_eq!(parts.last(), Some(&format!("PAYL,101,2601,{}", 2600 * 2048 + (2 << 20)).as_str()), "{}", a);
    // the frame loop's stages are untouched
    assert!(a.starts_with("STEP,0,9.9E37,"), "{}", a);
}

#[test]
fn every_payload_answer_holds_whole_reads() {
    // a writer adds reads of 26 frames in 53,248 bytes while the answer is read: each answer's frames and bytes are
    // those of its reads, never one counter a read ahead of the others. Nothing waits for time: the reader reads until
    // it has seen every read
    const READS: u64 = 20_000;
    let p = Payload::new();
    std::thread::scope(|s| {
        s.spawn(|| {
            for _ in 0..READS {
                p.add(26, 26 * 2048);
            }
        });
        loop {
            let a = p.answer();
            let n: Vec<u64> = a.split(',').skip(1).map(|x| x.parse().unwrap()).collect();
            assert_eq!((n[1], n[2]), (26 * n[0], 26 * 2048 * n[0]), "{}", a);
            if n[0] == READS {
                break;
            }
        }
    });
}

#[test]
fn every_step_is_one_picture_and_the_kept_causes_are_disjoint() {
    use Picture::*;
    // (session, fresh, shows, late): a session's step is unknown whatever it drew; a new frame makes a new picture,
    // also while the workers hold another batch; without one, no waveform is blank before late or no batch
    let cases = [
        ((true, true, true, true), Unknown),
        ((true, false, false, false), Unknown),
        ((false, true, true, true), New),
        ((false, true, false, false), New),
        ((false, false, false, true), Blank),
        ((false, false, false, false), Blank),
        ((false, false, true, true), Late),
        ((false, false, true, false), NoBatch),
    ];
    for ((session, fresh, shows, late), want) in cases {
        assert_eq!(Picture::of(session, fresh, shows, late), want, "{:?}", (session, fresh, shows, late));
    }
    // the steps add up: each lands in exactly one count of a local instance (the global one is the frame loop's)
    let p = Pictures::new();
    for ((session, fresh, shows, late), _) in cases {
        p.add(Picture::of(session, fresh, shows, late), None);
    }
    let a = p.answer();
    let f: Vec<&str> = a.split(',').collect();
    let want = ["2", "1", "1", "2", "2", "0", "9.9E37", "9.9E37", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0"];
    assert_eq!(f, want, "{}", a);
}

#[test]
fn the_latency_is_a_tail_of_the_merged_batches() {
    // injected latencies: 98 merges 20 ms after their batch was fed, two 200 ms; steps without a merge add none
    let p = Pictures::new();
    for _ in 0..98 {
        p.add(Picture::New, Some(20_000_000));
    }
    p.add(Picture::New, Some(200_000_000));
    p.add(Picture::New, Some(200_000_000));
    p.add(Picture::Late, None);
    p.add(Picture::NoBatch, None);
    let a = p.answer();
    let f: Vec<&str> = a.split(',').collect();
    assert_eq!(f[..6], ["100", "1", "1", "0", "0", "100"], "{}", a);
    let at = |i: usize| f[i].parse::<f64>().unwrap();
    assert!((20e-3..=25e-3).contains(&at(6)) && (200e-3..=250e-3).contains(&at(7)), "{}", a);
}

// Break it catches (the lock's trial, `board::dho::hw::plan::ReadCost::trial_read`): a late count that takes another
// kind of picture, or steps that count a blank or a recording session's picture (no waveform to be late), or leave out
// a step that kept its picture with no batch. New, late and no batch are the steps; blank and unknown are not.
#[test]
fn the_late_pictures_are_counted_against_the_steps_with_a_waveform() {
    let p = Pictures::new();
    assert_eq!(p.late_of(), (0, 0));
    for (picture, n) in [(Picture::New, 40), (Picture::Late, 2), (Picture::NoBatch, 8), (Picture::Blank, 5)] {
        (0..n).for_each(|_| p.add(picture, None));
    }
    p.add(Picture::Unknown, None);
    assert_eq!(p.late_of(), (2, 50), "two late of fifty steps");
    p.add(Picture::Late, None);
    assert_eq!(p.late_of(), (3, 51), "a late one is a step too");
}

// Break it catches: records per picture lost past the recent ones (the sums), a median or extremes of more than the
// recent pictures or of empty places, or the fields out of the order a reader of fields 9-15 expects.
#[test]
fn the_records_of_the_pictures_give_their_spread_and_their_recent_extremes() {
    let p = Pictures::new();
    let fields = |a: &str| a.split(',').skip(8).take(7).map(str::to_string).collect::<Vec<_>>();
    p.records(Some(100), true);
    p.records(Some(50), true);
    p.records(Some(110), true);
    let a = p.answer();
    assert_eq!(fields(&a), ["3", "260", "24600", "50", "100", "110", "0"], "{}", a);
    // an even number: the median is the upper of the two middle ones
    p.records(Some(120), true);
    let a = p.answer();
    assert_eq!(fields(&a), ["4", "380", "39000", "50", "110", "120", "0"], "{}", a);
    // past the recent ones: the sums keep every picture, the extremes and the median the last 256
    for _ in 0..RECENT {
        p.records(Some(90), true);
    }
    let a = p.answer();
    assert_eq!(fields(&a), ["260", "23420", "2112600", "90", "90", "90", "0"], "{}", a);
}

// Break it catches (the owner's flicker gate of 2026-12-09: the spread over the pictures on time): a late picture
// counted on time, one on time left out, a step without a new picture counted, the on-time sums other than those of
// fields 9-11 for the same pictures, or fields 16-18 out of their order after the fifteen before them.
#[test]
fn the_pictures_on_time_have_sums_of_their_own() {
    let p = Pictures::new();
    p.records(Some(10), true);
    p.records(Some(20), false);
    p.records(None, true);
    p.records(Some(12), true);
    let a = p.answer();
    let f: Vec<&str> = a.split(',').collect();
    assert_eq!(f.len(), 18, "{}", a);
    // every new picture in fields 9-15, the late one too; those on time alone in 16-18
    assert_eq!(f[8..], ["3", "42", "644", "10", "12", "20", "0", "2", "22", "244"], "{}", a);
}

// Break it catches: a picture whose merge took a batch after the step it was meant for counted on time, one merged in
// its own step or a later one (meant ahead) counted late, or a picture without a target or without a step clock late.
#[test]
fn a_picture_is_on_time_unless_its_merge_took_a_batch_meant_for_an_earlier_step() {
    use crate::pacing::{Snapshot, Steps};
    let steps: &'static Steps = Box::leak(Box::new(Steps::new()));
    let _clock = own_clock(steps);
    steps.publish(Snapshot { step: 12, next_ns: 0, period_ns: 33_333_333 });
    assert!(on_time(None), "nothing merged with a target");
    assert!(on_time(Some(12)) && on_time(Some(13)), "merged in its step, or meant for a later one");
    assert!(!on_time(Some(11)) && !on_time(Some(0)), "merged a step or more after its own");
    // a write in the way of every look: no step to compare with
    steps.stall(true);
    assert!(on_time(Some(11)));
    steps.stall(false);
    assert!(!on_time(Some(11)));
}

// Break it catches (review of #1052): a test's step clock left on its thread after the test (the test harness may run
// the next test on the same thread, whose `on_time` would then read it instead of the frame loop's clock), or the
// clock before it not put back when a guard inside another ends, or not put back when the test panics.
#[test]
fn a_tests_own_clock_ends_with_its_guard() {
    use crate::pacing::{Snapshot, Steps};
    let clock = |n: u64| -> &'static Steps {
        let steps: &'static Steps = Box::leak(Box::new(Steps::new()));
        steps.publish(Snapshot { step: n, next_ns: 0, period_ns: 33_333_333 });
        steps
    };
    let ours = |steps: &'static Steps| std::ptr::eq(super::clock(), steps);
    let (outer, inner) = (clock(20), clock(30));
    assert!(std::ptr::eq(super::clock(), crate::pacing::steps()), "the frame loop's clock without a guard");
    {
        let _outer = own_clock(outer);
        assert!(ours(outer) && !on_time(Some(19)));
        {
            let _inner = own_clock(inner);
            assert!(ours(inner) && !on_time(Some(29)));
        }
        assert!(ours(outer) && on_time(Some(20)), "the clock before the inner guard is back");
    }
    assert!(std::ptr::eq(super::clock(), crate::pacing::steps()), "the guard dropped: the frame loop's clock");
    // a panic while the guard lives: the clock is put back as the guard unwinds
    let caught = std::panic::catch_unwind(|| {
        let _g = own_clock(clock(40));
        panic!("a failing test");
    });
    assert!(caught.is_err() && std::ptr::eq(super::clock(), crate::pacing::steps()), "put back after a panic");
}
