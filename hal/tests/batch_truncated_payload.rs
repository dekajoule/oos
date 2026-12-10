// SPDX-License-Identifier: GPL-2.0-or-later
//! A short C2H batch must not expose even the complete frames preceding its missing bytes.

use oos_hal::dho::bus::{DmaBuf, Recorder};
use oos_hal::dho::seq::{deinterleave, execute_bus, Error, Step};
use std::io::ErrorKind;

#[test]
fn batch_reads_publish_all_frames_or_none() {
    for (frame, stride) in [(16, 16), (10, 16), (10, 32)] {
        let frames = 3;
        let expected = frames * stride;
        let mut wire = vec![0xff; expected + stride];
        let codes: Vec<Vec<u16>> =
            (0..frames).map(|i| (0..frame / 2).map(|j| (100 * (i + 1) + j) as u16).collect()).collect();
        for (slot, words) in wire.chunks_exact_mut(stride).zip(&codes) {
            for (bytes, word) in slot[..frame].chunks_exact_mut(2).zip(words) {
                bytes.copy_from_slice(&word.to_le_bytes());
            }
        }
        let steps = [if stride == frame.div_ceil(8) * 8 {
            Step::Read { frames, frame }
        } else {
            Step::ReadPadded { frames, frame, stride }
        }];
        let (mut bar, mut dma) = (Recorder::default(), DmaBuf::new());
        let check = |dma: &DmaBuf| {
            assert_eq!(dma.data().len(), frames * frame);
            for (bytes, words) in dma.data().chunks_exact(frame).zip(&codes) {
                assert_eq!(&deinterleave(bytes, 1)[0], words);
            }
        };
        // Warm the same buffer, so a failed read must hide both earlier data and its own partial data.
        execute_bus(&steps, &mut bar, &mut &wire[..expected], &mut dma, |_| {}).unwrap();
        check(&dma);
        for len in 0..=expected + stride {
            let mut stream = &wire[..len];
            let result = execute_bus(&steps, &mut bar, &mut stream, &mut dma, |_| {});
            if len < expected {
                assert!(
                    matches!(result, Err(Error::Dma { kind: ErrorKind::UnexpectedEof, .. })),
                    "frame {frame}, stride {stride}, length {len}: {result:?}"
                );
                assert!(dma.data().is_empty(), "partial or stale data at length {len}");
                execute_bus(&steps, &mut bar, &mut &wire[..expected], &mut dma, |_| {}).unwrap();
            } else {
                // A stream may contain the next play. Consume only the requested batch.
                result.unwrap();
                assert_eq!(stream, &wire[expected..len]);
            }
            check(&dma);
        }
    }
}
