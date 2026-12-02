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
    let a = answer();
    let parts: Vec<&str> = a.split(';').collect();
    assert_eq!(parts.len(), Stage::ALL.len());
    for (p, s) in parts.iter().zip(Stage::ALL) {
        let f: Vec<&str> = p.split(',').collect();
        assert_eq!(f.len(), 6, "{}", p);
        assert_eq!(f[0], s.name());
        // a stage nothing timed yet (tests do not run the frame loop): every percentile unknown
        if f[1] == "0" {
            assert!(f[2..].iter().all(|x| *x == "9.9E37"), "{}", p);
        }
    }
}

#[test]
fn a_lap_times_the_stage_since_the_mark() {
    // the Present stage: the frame loop of the scope is the only other writer, and tests do not run it
    let (before, cpu_before) = (wall(Stage::Present).count(), cpu(Stage::Present).count());
    let mut m = Mark::now();
    m.lap(Stage::Present);
    m.lap(Stage::Present);
    assert_eq!(wall(Stage::Present).count(), before + 2);
    assert_eq!(cpu(Stage::Present).count(), cpu_before + 2, "Linux and macOS have the thread's CPU clock");
}

#[test]
fn the_thread_cpu_clock_counts_only_this_thread() {
    // work on another thread does not move this thread's clock by its amount; work here moves it
    let t0 = thread_cpu_ns().unwrap();
    let spin = |n: u64| (0..n).fold(0u64, |a, i| std::hint::black_box(a.wrapping_add(i * i)));
    let other = std::thread::spawn(move || {
        let s0 = thread_cpu_ns().unwrap();
        std::hint::black_box(spin(20_000_000));
        thread_cpu_ns().unwrap() - s0
    })
    .join()
    .unwrap();
    let t1 = thread_cpu_ns().unwrap();
    std::hint::black_box(spin(20_000_000));
    let t2 = thread_cpu_ns().unwrap();
    assert!(other > 0 && t2 > t1, "work moves the clock of its own thread");
    assert!(t1 - t0 < other, "waiting for the other thread's work is not this thread's time");
    assert!(t1 >= t0, "the clock never goes back");
}
