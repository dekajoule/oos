// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Compare per-channel and shared-lane column reductions at the eight-group vector boundary (ADR 0083).

use oos_dsp::columns::Projection;
use oos_dsp::kernels::REFERENCE;

const LANES: usize = 8; // 128-bit vector of native u16 codes

#[test]
fn column_extremes_match_at_record_and_vector_boundaries() {
    for stride in [1, 2, 4] {
        for count in [0, 1, LANES - 1, LANES, LANES + 1] {
            for pattern in 0..4 {
                let words: Vec<u16> = (0..count * stride)
                    .map(|i| match pattern {
                        0 => u16::MIN,
                        1 => u16::MAX,
                        2 => {
                            if (i / stride + i % stride) % 2 == 0 {
                                u16::MIN
                            } else {
                                u16::MAX
                            }
                        }
                        _ => (i as u16).wrapping_mul(7919),
                    })
                    .collect();
                // A dense column, several columns with a tail, and sparse columns with empty ranges.
                for x_per_sample in [0.0625, 0.25, 2.0] {
                    let m = Projection { ti: 0.0, x_per_sample, x0: 0.0, y_per_volt: 1.0, y0: 0.0 };
                    let (mut lo, mut hi) = ([123; 4], [456; 4]);
                    for column in 0..2 * (LANES + 1) + 1 {
                        let a = m.column_edge(column, count);
                        let b = m.column_edge(column + 1, count);
                        (REFERENCE.lane_extremes)(&words, stride, a, b, &mut lo, &mut hi);
                        for lane in 0..stride {
                            let expected = (REFERENCE.word_extremes)(&words, stride, lane, a, b);
                            assert_eq!(
                                (lo[lane], hi[lane]),
                                expected,
                                "count={count} stride={stride} pattern={pattern} column={column} lane={lane} {a}..{b}"
                            );
                            if a == b {
                                assert_eq!(expected, (u16::MAX, u16::MIN));
                            } else if pattern < 2 {
                                let rail = if pattern == 0 { u16::MIN } else { u16::MAX };
                                assert_eq!(expected, (rail, rail));
                            }
                        }
                    }
                }
            }
        }
    }
}
