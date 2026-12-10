// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::columns::{column_spans, Codes, Projection, Spans};

#[test]
fn extreme_codes_keep_their_reference_bounds_and_count() {
    let projection = Projection { ti: 0.0, x_per_sample: 0.125, x0: 0.0, y_per_volt: 1.0, y0: 0.0 };
    for words in [vec![u16::MIN; 8], vec![u16::MAX; 8], vec![u16::MIN, u16::MAX, 0, 65535, 0, 65535, 0, 65535]] {
        let mut spans = Spans::default();
        assert!(column_spans(
            Codes { words: &words, stride: 1, lane: 0 },
            projection,
            1,
            256,
            |code| f32::from(code) / 257.0,
            &mut spans,
        ));
        let min = words.iter().copied().min().unwrap() / 257;
        let max = words.iter().copied().max().unwrap() / 257;
        assert_eq!(spans.first_column(), 0);
        assert_eq!(spans.rows(), &[(min as i16, max as i16)]);
        let sources: Vec<_> = spans.sources().collect();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].samples, 0..words.len());
        assert_eq!(sources[0].join, None);
    }
}
