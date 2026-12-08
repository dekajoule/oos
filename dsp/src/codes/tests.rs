// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use crate::edges::near::{edge_smooth_near, near_span};

/// 1 V/div at 7500 codes a division, 0.1 V offset.
const SCALE: Scale = Scale { zero: 32768, per_code: 1.0 / 7500.0, offset: 0.1 };

/// A record of `n` samples a lane, `stride` lanes, lane `word` from `sig`, the others pseudo-random codes.
fn record(stride: usize, word: usize, n: usize, sig: impl Fn(usize) -> u16) -> Vec<u8> {
    let mut r = 99u32;
    let mut out = Vec::with_capacity(2 * stride * n);
    for i in 0..n {
        for k in 0..stride {
            r = r.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let x = if k == word { sig(i) } else { (r >> 16) as u16 };
            out.extend_from_slice(&x.to_le_bytes());
        }
    }
    out
}

/// A test signal: its code at sample `i`.
type Signal = Box<dyn Fn(usize) -> u16>;

/// The test signals with pseudo-random noise, clipped to the codes 0 and 65535 where they reach the rails.
fn signals() -> Vec<(&'static str, Signal)> {
    let noise = |i: usize, a: f64| {
        let r = (i as u32).wrapping_mul(2_654_435_761).rotate_left(13).wrapping_mul(1_103_515_245);
        ((r >> 16) as f64 / 65536.0 - 0.5) * a
    };
    let clip = |x: f64| x.round().clamp(0.0, 65535.0) as u16;
    vec![
        // rail to rail: every code 0 or 65535
        ("rails", Box::new(|i| if (i / 700) % 2 == 1 { u16::MAX } else { 0 })),
        // edges over 60 samples with noise, and spikes to the rails
        (
            "noisy square",
            Box::new(move |i| {
                let ph = (i % 1400) as f64;
                let x = 20_000.0 + 25_000.0 * ((ph - 650.0) / 60.0).clamp(0.0, 1.0)
                    - 25_000.0 * ((ph - 1350.0) / 60.0).clamp(0.0, 1.0);
                match i % 997 {
                    0 => 0,
                    500 => u16::MAX,
                    _ => clip(x + noise(i, 3000.0)),
                }
            }),
        ),
        // a sine clipped at both rails, noise larger than the band
        ("clipped sine", Box::new(move |i| clip(32_768.0 + 50_000.0 * (i as f64 / 2100.0).sin() + noise(i, 6000.0)))),
        // one slow ramp: the only crossing far from most trigger points
        ("ramp", Box::new(|i| (i * 7).min(65_535) as u16)),
        ("flat", Box::new(move |i| clip(32_768.0 + noise(i, 400.0)))),
    ]
}

// Break it catches: a lane that reads another word of the group, a short last group dropped or read past the end, an
// odd trailing byte read as a word, a batch boundary that changes a value
#[test]
fn a_lane_decodes_its_word_of_every_group_in_any_batches() {
    for stride in [1, 2, 4] {
        for word in 0..stride {
            for n in [0, 1, 2, 7, 64, 65] {
                let full = record(stride, word, n, |i| [0, u16::MAX, 32_768, 1, 65_534][i % 5]);
                // every cut of the last group, and an odd byte at the end
                for cut in 0..2 * stride {
                    let bytes = &full[..full.len().saturating_sub(cut)];
                    let lane = Lane { stride, word };
                    let len = lane.len(bytes);
                    let whole = n.saturating_sub(1) * stride + word < bytes.len() / 2;
                    assert_eq!(
                        len,
                        if n > 0 && whole { n } else { n.saturating_sub(1) },
                        "{} {} {} {}",
                        stride,
                        word,
                        n,
                        cut
                    );
                    let mut all = Vec::new();
                    lane_volts_into(bytes, lane, 0..len, SCALE, &mut all);
                    let codes: Vec<u16> = (0..len).map(|i| [0, u16::MAX, 32_768, 1, 65_534][i % 5]).collect();
                    assert_eq!(all, codes.iter().map(|&x| volt(x, SCALE)).collect::<Vec<_>>());
                    let mut parts = Vec::new();
                    let mut v = vec![7.0; 3];
                    for r in [0..len / 3, len / 3..len / 3, len / 3..len] {
                        lane_volts_into(bytes, lane, r, SCALE, &mut v);
                        parts.extend_from_slice(&v);
                    }
                    assert_eq!(all, parts);
                }
            }
        }
    }
}

// Break it catches: a code scale off by one code, a rounding of the difference to zero, a lost sign of the scale
#[test]
fn volts_are_the_affine_map_of_the_code() {
    let s = Scale { zero: 32_768, per_code: 0.25, offset: 1.5 };
    assert_eq!(volt(32_768, s), -1.5);
    assert_eq!(volt(0, s), -32_768.0 * 0.25 - 1.5);
    assert_eq!(volt(u16::MAX, s), 32_767.0 * 0.25 - 1.5);
    let flip = Scale { per_code: -0.25, ..s };
    assert_eq!(volt(0, flip), 32_768.0 * 0.25 - 1.5);
    assert_eq!(volt(u16::MAX, Scale { zero: 0, per_code: 1.0, offset: 0.0 }), 65_535.0);
}

// Break it catches: a refinement from the codes that differs in any bit from the search on the decoded lane (another
// edge, another time, another nearest edge), a near window that misses samples at either end of the record, a
// search within the near window (AC and LF reject) that decodes beyond it, also one kept to the near window of a column
// wider than its smoothing (a map wider than the screen's columns)
#[test]
fn refine_lane_equals_the_search_on_the_decoded_lane() {
    let (mut cases, mut wide, mut found) = (0, 0, 0);
    // the bounded searches: cases and those that found an edge
    let mut bounded = (0, 0);
    for (name, sig) in signals() {
        for (stride, n, cut) in [(1, 6001, 0), (2, 4003, 1), (4, 3001, 3)] {
            let word = stride - 1;
            let full = record(stride, word, n, &sig);
            let bytes = &full[..full.len() - cut];
            let lane = Lane { stride, word };
            let len = lane.len(bytes);
            for s in [SCALE, Scale { per_code: -SCALE.per_code, ..SCALE }] {
                let mut v = Vec::new();
                lane_volts_into(bytes, lane, 0..len, s, &mut v);
                for pre in [0, 1, 40, len / 2, len / 2 + 13, 2 * len / 3, len - 41, len - 1] {
                    for l in [1, 4, 16] {
                        // the last: AC and LF reject on a map whose columns are narrower than the screen's
                        for (span, col) in [(len / 2, 0), (near_span(l).min(len / 2), 0), (len, 0), (len / 2, 4 * l)] {
                            for level in [0.9f32, -4.2, volt(u16::MAX, s)] {
                                for hyst in [0.0f32, 0.3] {
                                    for (rising, either) in [(true, false), (false, false), (true, true)] {
                                        let seek = EdgeSeek::new(level, hyst, rising, either, span, l);
                                        let seek = if col > 0 { seek.near(col) } else { seek };
                                        let mut decoded = Vec::new();
                                        let mut scratch = Vec::new();
                                        let got = refine_lane(
                                            |r, out| {
                                                decoded.push(r.clone());
                                                lane_volts_into(bytes, lane, r, s, out)
                                            },
                                            len,
                                            pre,
                                            seek,
                                            &mut scratch,
                                        );
                                        let want = edge_smooth_near(&v, pre, seek, |_| true);
                                        let what = format!("{} stride {} pre {} {:?}", name, stride, pre, seek);
                                        assert_eq!((got.edge, got.any), want, "{}", what);
                                        let (a, b) = near_window(pre, len, seek);
                                        assert_eq!(decoded[0], a..b, "{}", what);
                                        if seek.span <= near_span(l) || seek.bounded {
                                            assert!(!got.wide && decoded.len() == 1, "{}: beyond the window", what);
                                        }
                                        assert_eq!(decoded.len(), 1 + got.wide as usize, "{}", what);
                                        if got.wide {
                                            assert_eq!(decoded[1], 0..len, "{}", what);
                                        }
                                        if seek.bounded {
                                            bounded.0 += 1;
                                            bounded.1 += got.edge.is_some() as usize;
                                            continue;
                                        }
                                        wide += got.wide as usize;
                                        found += got.edge.is_some() as usize;
                                        cases += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    // both ways of answering and both outcomes are covered
    assert!(cases > 30_000 && wide * 4 > cases && found * 4 > cases, "{} cases, {} wide, {} found", cases, wide, found);
    assert!((cases - wide) * 4 > cases, "{} cases, {} wide", cases, wide);
    assert!(bounded.0 > 10_000 && bounded.1 * 10 > bounded.0, "{:?} bounded cases, found", bounded);
}
