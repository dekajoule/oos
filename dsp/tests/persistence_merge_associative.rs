// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

// Exercise the same reduction used by the drawing pipeline, including its sparse blocks.
#[path = "../../ui/src/drawpipe/maps.rs"]
mod maps;

fn merge(a: &[u16], b: &[u16]) -> Vec<u16> {
    let mut result = a.to_vec();
    maps::add_map(&mut result, b);
    result
}

#[test]
fn saturating_planes_are_associative_and_zero_is_identity() {
    let mut state = 0x1234_5678_u32;
    for len in [0, 1, 63, 64, 65, 193] {
        let zero = vec![0; len];
        for case in 0..32 {
            let mut plane = || {
                (0..len)
                    .map(|i| {
                        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        match (case + i) % 8 {
                            0 => 0,
                            1 => u16::MAX,
                            2 => u16::MAX - 1,
                            _ => (state >> 16) as u16,
                        }
                    })
                    .collect::<Vec<_>>()
            };
            let (a, b, c) = (plane(), plane(), plane());
            let left = merge(&merge(&a, &b), &c);
            let right = merge(&a, &merge(&b, &c));
            assert_eq!(left, right, "length {len}, case {case}");
            for i in 0..len {
                let expected = (u32::from(a[i]) + u32::from(b[i]) + u32::from(c[i])).min(u32::from(u16::MAX));
                assert_eq!(u32::from(left[i]), expected, "length {len}, case {case}, pixel {i}");
            }
            assert_eq!(merge(&a, &zero), a);
            assert_eq!(merge(&zero, &a), a);
            let mut moved = b.clone();
            let mut destination = a.clone();
            maps::move_map(&mut destination, &mut moved);
            assert_eq!(destination, merge(&a, &b));
            assert_eq!(moved, zero);
            maps::clear_map(&mut destination);
            assert_eq!(destination, zero);
        }
    }
}
