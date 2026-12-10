// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The read executor must deliver whole records to the decoder, including when a batch is truncated.

use oos_hal::dho::bus::{DmaBuf, Recorder};
use oos_hal::dho::seq::{deinterleave, execute_bus, frame_stride, Step};

#[test]
fn batch_read_preserves_codes_and_rejects_partial_records() {
    let mut dma = DmaBuf::new();
    let mut bar = Recorder::default();
    for mask in 1u32..16 {
        let channels: Vec<_> = (0..4).filter(|ch| mask & (1 << ch) != 0).collect();
        let ratio = channels.len();
        if !matches!(ratio, 1 | 2 | 4) {
            continue;
        }
        for samples in [1, 7, 8, 65] {
            let frame = samples * ratio * 2;
            let stride = frame_stride(frame);
            let frames = 5;
            let mut wire = vec![0xff; frames * stride];
            let mut expected: [Vec<u16>; 4] = Default::default();
            for (record, slot) in wire.chunks_exact_mut(stride).enumerate() {
                for sample in 0..samples {
                    for (word, &ch) in channels.iter().enumerate() {
                        let code = (record * 8191 + sample * 127 + ch * 997) as u16;
                        let offset = (sample * ratio + word) * 2;
                        slot[offset..offset + 2].copy_from_slice(&code.to_le_bytes());
                        expected[ch].push(code);
                    }
                }
            }
            for split in 0..=frames {
                let (first, last) = wire.split_at(split * stride);
                let mut actual: [Vec<u16>; 4] = Default::default();
                for mut batch in [first, last] {
                    let steps = [Step::Read { frames: batch.len() / stride, frame }];
                    execute_bus(&steps, &mut bar, &mut batch, &mut dma, |_| {}).unwrap();
                    for (out, codes) in actual.iter_mut().zip(deinterleave(dma.data(), mask)) {
                        out.extend(codes);
                    }
                }
                assert_eq!(actual, expected, "mask {mask:#x}, samples {samples}, split {split}");
            }
            // Every interior byte split of each wire record, including its padding, is a short batch.
            for record in 0..frames {
                for offset in 1..stride {
                    let mut partial = &wire[..record * stride + offset];
                    let steps = [Step::Read { frames: record + 1, frame }];
                    let result = execute_bus(&steps, &mut bar, &mut partial, &mut dma, |_| {});
                    assert!(result.is_err(), "mask {mask:#x}, record {record}, offset {offset}");
                    assert!(dma.data().is_empty(), "a failed read must not expose codes");
                }
            }
        }
    }
}
