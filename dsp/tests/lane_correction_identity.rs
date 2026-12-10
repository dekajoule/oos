// SPDX-License-Identifier: GPL-2.0-or-later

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
fn non_identity_offsets_change_only_the_selected_lane() {
    let offsets = [1, -2, 3, -4, 5, -6, 7, -8];
    for stride in 1..=4 {
        for lane in 0..stride {
            for remainder in 0..stride {
                // Exercise every partial group after more than one offset cycle.
                let original: Vec<u16> = (0..(17 * stride + remainder)).map(|i| 1000 + i as u16).collect();
                let mut words = original.clone();
                (REFERENCE.correct_lane)(&mut words, stride, lane, &offsets);
                for (i, (&actual, &before)) in words.iter().zip(&original).enumerate() {
                    let expected = if i % stride == lane {
                        (i32::from(before) - offsets[(i / stride) % 8]) as u16
                    } else {
                        before
                    };
                    assert_eq!(actual, expected, "stride {stride}, lane {lane}, remainder {remainder}, word {i}");
                }
            }
        }
    }
}
