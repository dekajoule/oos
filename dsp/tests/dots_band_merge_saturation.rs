// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::codes::Scale;
use oos_dsp::columns::{deposit_dots, Codes, Projection};

#[test]
fn dense_sample_bands_merge_to_the_saturated_whole_record() {
    const WIDTH: usize = 3;
    const HEIGHT: usize = 3;
    const SAMPLES_PER_COLUMN: usize = 1024;
    const WEIGHT: u16 = 64;
    let scale = Scale { zero: 16, per_code: 1.0, offset: 0.0 };
    let projection =
        Projection { ti: 0.0, x_per_sample: 1.0 / SAMPLES_PER_COLUMN as f64, x0: 0.0, y_per_volt: 1.0, y0: 1.0 };
    // Column zero has one dense row; the other columns spread their dots over two rows.
    let words: Vec<u16> = (0..WIDTH * SAMPLES_PER_COLUMN)
        .map(|i| if i < SAMPLES_PER_COLUMN { 16 } else { 15 + 2 * (i % 2) as u16 })
        .collect();
    let mut whole = [0; WIDTH * HEIGHT];
    assert!(deposit_dots(
        Codes { words: &words, stride: 1, lane: 0 },
        projection,
        scale,
        WIDTH,
        HEIGHT,
        WEIGHT,
        &mut whole,
    ));
    assert_eq!(whole, [0, 32768, 32768, u16::MAX, 0, 0, 0, 32768, 32768]);

    // Split inside columns, so independent sample bands deposit into overlapping cells.
    let mut merged = [0u16; WIDTH * HEIGHT];
    let cuts = [0, 512, 1536, 2560, words.len()];
    for band in cuts.windows(2) {
        let mut plane = [0u16; WIDTH * HEIGHT];
        let local = Projection { ti: projection.ti - band[0] as f64, ..projection };
        assert!(deposit_dots(
            Codes { words: &words[band[0]..band[1]], stride: 1, lane: 0 },
            local,
            scale,
            WIDTH,
            HEIGHT,
            WEIGHT,
            &mut plane,
        ));
        assert!(plane.iter().all(|&cell| cell < u16::MAX), "no band saturates on its own");
        for (cell, partial) in merged.iter_mut().zip(plane) {
            *cell = cell.saturating_add(partial);
        }
    }
    assert_eq!(merged, whole);
}
