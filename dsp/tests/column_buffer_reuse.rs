// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Clearing a reused plane and reusing Lines scratch must isolate consecutive frames.

use oos_dsp::codes::{volt, Scale};
use oos_dsp::columns::{column_spans, deposit_dots, Codes, Projection, Spans};

const WIDTH: usize = 31;
const HEIGHT: usize = 17;
const SCALE: Scale = Scale { zero: 32, per_code: 0.5, offset: 0.0 };

fn draw(lines: bool, words: &[u16], projection: Projection, plane: &mut [u16], spans: &mut Spans) {
    let codes = Codes { words, stride: 2, lane: 1 };
    if lines {
        assert!(column_spans(codes, projection, WIDTH, HEIGHT, |code| volt(code, SCALE), spans));
        for (offset, &(first, last)) in spans.rows().iter().enumerate() {
            for row in first..=last {
                let cell = &mut plane[row as usize * WIDTH + spans.first_column() + offset];
                *cell = cell.saturating_add(1000);
            }
        }
    } else {
        assert!(deposit_dots(codes, projection, SCALE, WIDTH, HEIGHT, 1000, plane));
    }
}

#[test]
fn cleared_reused_buffer_matches_fresh_planes_for_lines_and_dots() {
    let dense: Vec<u16> = (0..256).map(|i| ((i * 13 + 19) % 70) as u16).collect();
    let short = [7, 45, 9, 20, 2, 33, 5]; // incomplete final interleave group
    let empty = [];
    let base = Projection { ti: 0.0, x_per_sample: 0.5, x0: 0.0, y_per_volt: 1.0, y0: 8.0 };
    let frames: [(&[u16], Projection); 7] = [
        (&dense, base),
        (&short, Projection { x0: 8.3, x_per_sample: 3.2, ..base }),
        (&empty, base),
        (&dense, Projection { ti: 40.0, x0: -2.0, y_per_volt: -2.0, ..base }),
        (&short, Projection { x0: 60.0, ..base }),
        (&dense, Projection { y0: 100.0, ..base }),
        (&dense, base),
    ];
    for lines in [true, false] {
        let mut reused = vec![0; WIDTH * HEIGHT];
        let mut scratch = Spans::default();
        for (frame, (words, projection)) in frames.iter().enumerate() {
            reused.fill(0);
            draw(lines, words, *projection, &mut reused, &mut scratch);
            let mut fresh = vec![0; WIDTH * HEIGHT];
            draw(lines, words, *projection, &mut fresh, &mut Spans::default());
            assert_eq!(reused, fresh, "lines={lines}, frame={frame}");
        }
    }
}
