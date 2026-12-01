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
fn an_unknown_cpu_time_stays_unknown() {
    let c = Clocks { wall: Tail::new(), cpu: Tail::new() };
    add(&c, 2_000, None);
    add(&c, 3_000, Some(1_500));
    assert_eq!((c.wall.count(), c.cpu.count()), (2, 1));
    let d = Clocks { wall: Tail::new(), cpu: Tail::new() };
    add(&d, 2_000, None);
    assert_eq!(d.cpu.quantile(0.5), None);
}

#[test]
fn no_accounting_between_two_readings_is_unknown_not_zero() {
    assert_eq!(cpu_between(Some(100), Some(4_100)), Some(4_000));
    // the kernel did not account the thread in between: the stage's CPU time is unknown
    assert_eq!(cpu_between(Some(100), Some(100)), None);
    assert_eq!(cpu_between(None, Some(100)), None);
}

#[test]
fn the_run_time_comes_from_the_first_field_of_schedstat() {
    // as the scope's kernel writes it (DHO924S, 2026-12-01)
    assert_eq!(schedstat_ns(b"17746769723 1618789933 63596\n"), Some(17_746_769_723));
    assert_eq!(schedstat_ns(b""), None);
    assert_eq!(schedstat_ns(b"x 1 2"), None);
    // where the kernel has the file, the clock goes forward with the work of this thread
    if let Some(a) = thread_cpu_ns() {
        let mut x = 0u64;
        for i in 0..2_000_000u64 {
            x = x.wrapping_mul(31).wrapping_add(i);
        }
        std::hint::black_box(x);
        assert!(thread_cpu_ns().unwrap() >= a);
    }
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
    let before = clocks(Stage::Present).wall.count();
    let mut m = Mark::now();
    m.lap(Stage::Present);
    m.lap(Stage::Present);
    assert_eq!(clocks(Stage::Present).wall.count(), before + 2);
}
