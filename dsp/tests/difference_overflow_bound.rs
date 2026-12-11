// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::columns::{RecordBand, MAX_DIFFERENCE_RECORDS};

#[test]
fn grant_and_overflow_match_direct_saturating_adds() {
    let (width, height) = (3, 5);
    for weight in [1u16, 24] {
        let mut map = vec![13u16; width * height];
        let mut expected = map.clone();
        let mut plane = vec![0; width * (height + 1)];
        let spans = [(0, 4), (1, 2), (3, 2)];
        let mut band = RecordBand::new(&mut map, &mut plane, width, weight).unwrap();
        for i in 0..=MAX_DIFFERENCE_RECORDS {
            // The extra record has a different closing row. Clamping the
            // individual endpoint would corrupt the prefix below that row.
            let rows = if i == MAX_DIFFERENCE_RECORDS { [(0, 1), (2, 4), (3, 3)] } else { spans };
            assert_eq!(band.deposit(0, &rows), usize::from(i == MAX_DIFFERENCE_RECORDS));
            for (column, (first, last)) in rows.into_iter().enumerate() {
                for row in first..=last {
                    let pixel = &mut expected[row as usize * width + column];
                    *pixel = pixel.saturating_add(weight);
                }
            }
        }
        band.fold();
        assert_eq!(map, expected);
        assert!(plane.iter().all(|&entry| entry == 0));
    }
}
