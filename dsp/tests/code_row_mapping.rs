// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The vertical mapping of `columns::column_spans`, from a native code to its screen row, over every code.

use oos_dsp::columns::{column_spans, Codes, Projection, Spans};

// Break it catches: a code lands on another row than its voltage, or is clipped differently at either screen edge.
#[test]
fn every_code_projects_to_its_row_or_off_screen() {
    // (volts per code, volts at code 0, rows per volt, row at 0 V). Every product and sum is exact in f32, so the
    // f64 arithmetic below is an independent oracle. The sets reach half rows and both signs of either scale.
    for (volts_per_code, volts_at_zero, y_per_volt, y0) in [
        (1.0f32, 0.0f32, 1.0f32, 0.0f32),
        (0.25, -8192.0, 0.5, 223.5),
        (0.125, -4096.0, -2.0, 224.0),
        (-0.5, 16384.0, 0.25, 0.5),
        (0.25, -8192.0, -1.0, 16383.5),
    ] {
        let volts = |code: u16| f32::from(code) * volts_per_code + volts_at_zero;
        let projection = Projection { ti: 0.0, x_per_sample: 1.0, x0: 0.0, y_per_volt, y0 };
        for height in [1, 448, 32768] {
            let mut spans = Spans::default();
            for code in u16::MIN..=u16::MAX {
                let codes = Codes { words: &[code], stride: 1, lane: 0 };
                assert!(column_spans(codes, projection, 1, height, volts, &mut spans));

                let v = f64::from(code) * f64::from(volts_per_code) + f64::from(volts_at_zero);
                let row = (v * f64::from(y_per_volt) + f64::from(y0)).round();
                let on_screen = (0.0..height as f64).contains(&row);
                let expected = if on_screen { (row as i16, row as i16) } else { (i16::MAX, i16::MIN) };
                assert_eq!(spans.rows(), &[expected], "code {code}, height {height}, {projection:?}");
            }
        }
    }
}
