// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Zero offsets leave every 16-bit code as it is, at every stride and lane. The offsets that do change a lane, and the
//! partial last group, are covered by `kernels::tests::correction_clamps_only_the_selected_lane`.

use oos_dsp::kernels::REFERENCE;

#[test]
fn identity_offsets_preserve_every_code_for_each_lane_and_stride() {
    for stride in 1..=4 {
        let original: Vec<u16> = (0..=u16::MAX).flat_map(|code| std::iter::repeat_n(code, stride)).collect();
        for lane in 0..stride {
            let mut words = original.clone();
            (REFERENCE.correct_lane)(&mut words, stride, lane, &[0; 8]);
            assert_eq!(words, original, "stride {stride}, lane {lane}");
        }
    }
}
