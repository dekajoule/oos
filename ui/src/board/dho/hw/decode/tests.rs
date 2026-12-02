// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The board's decode of the stock read-out held to the portable reference (`oos_dsp::codes`, ADR 0083).

use super::*;
use oos_dsp::codes::{lane_volts_into, Lane};

// Break it catches: a code map that puts a channel at another word than the decode, a fused decode
// (`seq::decode_volts_into`) or a window decode of the codes path (`volts`, `volt`) whose volts differ in any bit from
// the reference's, at the code limits, with a negative scale, for a record whose last group is short or that ends in an
// odd byte
#[test]
fn the_decode_gives_the_volts_of_the_reference() {
    let cals =
        [[(1.0, 0.1), (0.5, -0.2), (2.0, 0.0), (0.2, 0.05)], [(-1.0, 0.3), (10.0, 5.0), (0.001, -0.001), (-0.05, 0.0)]];
    // the code limits and their neighbours, then pseudo-random codes
    let mut r = 7u32;
    let words: Vec<u16> = [0, u16::MAX, 32_768, 32_767, 1, 65_534]
        .into_iter()
        .chain((0..4 * 37).map(|_| {
            r = r.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (r >> 16) as u16
        }))
        .collect();
    let all: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    let mut cases = 0;
    for cal in cals {
        for mask in 1u32..16 {
            for cut in (0..9).chain([all.len() - 3, all.len() - 2, all.len() - 1, all.len()]) {
                let bytes = &all[..all.len() - cut];
                let d = oos_hal::dho::seq::decode_volts(bytes, mask, cal);
                let m = oos_hal::dho::seq::code_map(mask, cal);
                for c in 0..4 {
                    let what = format!("mask {} CH{} {} bytes", mask, c + 1, bytes.len());
                    let Some(word) = m.word[c] else {
                        assert!(d[c].is_empty(), "{}", what);
                        continue;
                    };
                    let lane = Lane { stride: m.ratio, word };
                    let n = lane.len(bytes);
                    let mut want = Vec::new();
                    lane_volts_into(bytes, lane, 0..n, scale(m.affine[c]), &mut want);
                    assert_eq!(bits(&d[c]), bits(&want), "{}: fused decode", what);
                    let mut got = vec![1.0; 5];
                    volts(bytes, m.ratio, word, 0, n, m.affine[c], &mut got);
                    assert_eq!(bits(&got), bits(&want), "{}: window decode", what);
                    let one: Vec<f32> = (0..n).map(|i| volt(lane.code(bytes, i), m.affine[c])).collect();
                    assert_eq!(bits(&one), bits(&want), "{}: one word", what);
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 2 * 13 * 32);
}
