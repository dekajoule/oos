// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The sums of a channel's maps merge like one whole sum whatever the order of the merges (a drawer's set, the
//! frame loop's persistence, a clear): saturated at `u16::MAX`, with the blocks that hold no count only read.

use super::{add_map, clear_map, move_map};

fn merge(a: &[u16], b: &[u16]) -> Vec<u16> {
    let mut result = a.to_vec();
    add_map(&mut result, b);
    result
}

/// Lengths around the block size, so the last partial block is merged, moved and cleared too.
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
            move_map(&mut destination, &mut moved);
            assert_eq!(destination, merge(&a, &b));
            assert_eq!(moved, zero);
            clear_map(&mut destination);
            assert_eq!(destination, zero);
        }
    }
}

/// Four band planes folded into one Dots plane in each of the 24 orders, with `add_map` and with `move_map`: every
/// order gives the capped sum. The planes cross block boundaries, end in a partial block with counts, hold a block
/// empty in some bands and one empty in all of them, and one pixel saturates on the second merge. Whether a block
/// without counts is skipped only saves work and is not checked here; the results with such blocks are.
#[test]
fn every_band_order_produces_the_same_saturated_plane() {
    let mut bands = [[0u16; 194]; 4];
    for (band, values) in bands.iter_mut().zip([
        [40_000, 10, 0, 65_535, 100],
        [30_000, 20, 1, 0, 200],
        [1_000, 30, 65_534, 1, 300],
        [2_000, 40, 1, 0, 400],
    ]) {
        for (index, value) in [0, 1, 63, 64, 193].into_iter().zip(values) {
            band[index] = value;
        }
    }
    let expected: Vec<u16> = (0..194)
        .map(|pixel| bands.iter().map(|band| u32::from(band[pixel])).sum::<u32>().min(u32::from(u16::MAX)) as u16)
        .collect();
    let mut orders = 0;
    for a in 0..4 {
        for b in 0..4 {
            for c in 0..4 {
                for d in 0..4 {
                    if a == b || a == c || a == d || b == c || b == d || c == d {
                        continue;
                    }
                    let mut added = vec![0; 194];
                    let mut moved = vec![0; 194];
                    for index in [a, b, c, d] {
                        add_map(&mut added, &bands[index]);
                        let mut source = bands[index];
                        move_map(&mut moved, &mut source);
                        assert!(source.iter().all(|&pixel| pixel == 0));
                    }
                    assert_eq!(added, expected, "add order {a},{b},{c},{d}");
                    assert_eq!(moved, expected, "move order {a},{b},{c},{d}");
                    clear_map(&mut moved);
                    assert!(moved.iter().all(|&pixel| pixel == 0));
                    orders += 1;
                }
            }
        }
    }
    assert_eq!(orders, 24);
    // In order 0,1,2,3 the first pixel reaches saturation on the second merge.
    assert!(u32::from(bands[0][0]) + u32::from(bands[1][0]) > u32::from(u16::MAX));
    assert_eq!(expected[0], u16::MAX);
}
