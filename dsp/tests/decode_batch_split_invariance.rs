// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Native LE16 decode must preserve the order and value of every channel's codes across whole-record batch splits.

use oos_dsp::codes::{lane_volts_into, Lane, Scale};

// An identity scale makes the portable decode return every u16 code exactly as an f32.
const IDENTITY: Scale = Scale { zero: 0, per_code: 1.0, offset: 0.0 };

#[test]
fn whole_record_batch_splits_preserve_codes() {
    for mask in 1u32..16 {
        let stride = mask.count_ones() as usize;
        if !matches!(stride, 1 | 2 | 4) {
            continue;
        }
        let channels: Vec<_> = (0..4).filter(|ch| mask & (1 << ch) != 0).collect();
        for samples in [1, 7, 64, 65] {
            let frames = 5;
            let mut bytes = Vec::new();
            let mut expected = vec![Vec::new(); stride];
            for frame in 0..frames {
                for sample in 0..samples {
                    for (word, &ch) in channels.iter().enumerate() {
                        let code = match (frame + sample + ch) % 7 {
                            0 => 0,
                            1 => u16::MAX,
                            _ => (frame * 8191 + sample * 127 + ch * 997) as u16,
                        };
                        bytes.extend_from_slice(&code.to_le_bytes());
                        expected[word].push(f32::from(code));
                    }
                }
            }
            for (word, reference) in expected.iter().enumerate() {
                let lane = Lane { stride, word };
                let mut whole = Vec::new();
                lane_volts_into(&bytes, lane, 0..frames * samples, IDENTITY, &mut whole);
                assert_eq!(&whole, reference, "mask {mask:#x}, samples {samples}, lane {word}");
                for split in 0..=frames {
                    let (first, last) = bytes.split_at(split * samples * stride * 2);
                    let mut parts = Vec::new();
                    let mut decoded = Vec::new();
                    for batch in [first, last] {
                        lane_volts_into(batch, lane, 0..lane.len(batch), IDENTITY, &mut decoded);
                        parts.extend_from_slice(&decoded);
                    }
                    assert_eq!(parts, whole, "mask {mask:#x}, samples {samples}, lane {word}, split {split}");
                }
            }
        }
    }
}
