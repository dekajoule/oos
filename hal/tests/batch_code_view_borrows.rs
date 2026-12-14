// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The HAL half of the native code view contract: the packed DMA payload is retained and the channel map
//! describes its words without deinterleaving. The typed per-channel view is constructed in the UI.

use oos_hal::dho::{
    bus::{DmaBuf, Recorder},
    hz,
    seq::{code_map, execute_bus, frame_bytes, Settings, Step},
    target::DEPTHS,
};
use std::io::{self, Read};

struct RecordingRead<'a> {
    wire: &'a [u8],
    destination: Option<(usize, usize)>,
}

impl Read for RecordingRead<'_> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        assert!(self.destination.is_none(), "one full batch read");
        assert_eq!(dst.len(), self.wire.len());
        self.destination = Some((dst.as_ptr() as usize, dst.len()));
        dst.copy_from_slice(self.wire);
        Ok(dst.len())
    }
}

fn native_code(record: usize, point: usize, lane: usize) -> u16 {
    (record * 16_384 + point * 4 + lane) as u16
}

#[test]
fn batch_payload_and_code_map_keep_the_native_words() {
    const RECORDS: usize = 3;
    for mask in 1u32..=15 {
        let ratio = match mask.count_ones() {
            1 => 1,
            2 => 2,
            _ => 4,
        };
        for (_, depth) in DEPTHS {
            let p = hz::prep(mask, 200_000_000_000, depth as i128, 0);
            // Exercise every depth with bounded raw windows; do not allocate an entire deep record.
            let points = p.memsel.min(1251) as usize;
            let s = Settings { mask, depth: depth as i128, window: Some((points as u32, 0)), ..Settings::default() };
            let frame = 2 * points * ratio;
            assert_eq!(frame_bytes(&s, &p), frame, "mask {mask:#x}, depth {depth}");
            let stride = frame.div_ceil(8) * 8;
            let mut wire = vec![0xff; RECORDS * stride];
            for (record, slot) in wire.chunks_exact_mut(stride).enumerate() {
                for (i, word) in slot[..frame].as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    word.copy_from_slice(&native_code(record, i / ratio, i % ratio).to_le_bytes());
                }
            }
            let mut reader = RecordingRead { wire: &wire, destination: None };
            let mut dma = DmaBuf::new();
            execute_bus(
                &[Step::Read { frames: RECORDS, frame }],
                &mut Recorder::default(),
                &mut reader,
                &mut dma,
                |_| {},
            )
            .unwrap();
            let (start, len) = reader.destination.unwrap();
            let bytes = dma.data();
            assert_eq!(bytes.as_ptr() as usize, start, "DMA payload moved");
            assert_eq!(bytes.len(), RECORDS * frame);
            assert!(bytes.as_ptr() as usize + bytes.len() <= start + len);

            let map = code_map(mask, [(1.0, 0.0); 4]);
            assert_eq!(map.ratio, ratio);
            for channel in 0..4 {
                let lane = (mask & (1 << channel) != 0).then(|| {
                    if ratio == 4 {
                        channel
                    } else {
                        (mask & ((1 << channel) - 1)).count_ones() as usize
                    }
                });
                assert_eq!(map.word[channel], lane, "mask {mask:#x}, channel {channel}");
                if let Some(lane) = lane {
                    for (record, payload) in bytes.chunks_exact(frame).enumerate() {
                        let words = payload.as_chunks::<2>().0.iter().skip(lane).step_by(map.ratio);
                        assert_eq!(words.len(), points);
                        for (point, word) in words.enumerate() {
                            assert_eq!(u16::from_le_bytes([word[0], word[1]]), native_code(record, point, lane));
                        }
                    }
                }
            }
        }
    }
}
