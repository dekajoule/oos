// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Zero offsets leave every 16-bit code as it is, at every stride and lane. A non-zero table changes only the lane it
//! names. The partial last group is covered by `kernels::tests::correction_clamps_only_the_selected_lane`.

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

#[test]
fn a_non_identity_table_changes_only_the_named_lane() {
    let offsets = [1, 2, 3, 4, 5, 6, 7, 8];
    for stride in 1..=4 {
        // 64 groups: a multiple of the 8 offsets, and codes high enough that no subtraction clamps.
        let original: Vec<u16> = (0..64 * stride).map(|i| 1000 + i as u16).collect();
        for lane in 0..stride {
            let mut words = original.clone();
            (REFERENCE.correct_lane)(&mut words, stride, lane, &offsets);
            for (i, (&got, &was)) in words.iter().zip(&original).enumerate() {
                let want = if i % stride == lane { was - offsets[(i / stride) % 8] as u16 } else { was };
                assert_eq!(got, want, "stride {stride}, lane {lane}, word {i}");
            }
        }
    }
}
