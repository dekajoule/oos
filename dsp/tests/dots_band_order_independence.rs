// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The production map operations must give the same saturated Dots plane for every band order.

#[path = "../../ui/src/drawpipe/maps.rs"]
mod maps;

#[test]
fn every_band_order_produces_the_same_saturated_plane() {
    // Cross block boundaries, include empty blocks and retain unsaturated pixels as well.
    let mut bands = [[0u16; 130]; 4];
    for (band, values) in bands.iter_mut().zip([
        [40_000, 10, 0, 65_535, 100],
        [30_000, 20, 1, 0, 200],
        [1_000, 30, 65_534, 1, 300],
        [2_000, 40, 1, 0, 400],
    ]) {
        for (index, value) in [0, 1, 63, 64, 129].into_iter().zip(values) {
            band[index] = value;
        }
    }
    let expected: Vec<u16> = (0..130)
        .map(|pixel| bands.iter().map(|band| u32::from(band[pixel])).sum::<u32>().min(u16::MAX as u32) as u16)
        .collect();
    let mut orders = 0;
    for a in 0..4 {
        for b in 0..4 {
            for c in 0..4 {
                for d in 0..4 {
                    if a == b || a == c || a == d || b == c || b == d || c == d {
                        continue;
                    }
                    let mut added = vec![0; 130];
                    let mut moved = vec![0; 130];
                    for index in [a, b, c, d] {
                        maps::add_map(&mut added, &bands[index]);
                        let mut source = bands[index];
                        maps::move_map(&mut moved, &mut source);
                        assert!(source.iter().all(|&pixel| pixel == 0));
                    }
                    assert_eq!(added, expected, "add order {a},{b},{c},{d}");
                    assert_eq!(moved, expected, "move order {a},{b},{c},{d}");
                    maps::clear_map(&mut moved);
                    assert!(moved.iter().all(|&pixel| pixel == 0));
                    orders += 1;
                }
            }
        }
    }
    assert_eq!(orders, 24);
    // In order 0,1,2,3 the first pixel reaches saturation on the second merge.
    assert!(u32::from(bands[0][0]) + u32::from(bands[1][0]) > u16::MAX as u32);
    assert_eq!(expected[0], u16::MAX);
}
