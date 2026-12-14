// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use oos_dsp::columns::{Codes, ColumnSource, Projection};

pub const EMPTY: (i16, i16) = (i16::MAX, i16::MIN);

/// Forward scalar walk: project each sample once, without inverting column boundaries or reducing codes.
/// Use exactly representable horizontal projections to avoid ambiguous floating-point boundaries.
pub fn scalar_spans(
    codes: Codes<'_>,
    m: Projection,
    width: usize,
    height: usize,
    volts: impl Fn(u16) -> f32,
) -> (usize, Vec<(i16, i16)>, Vec<ColumnSource>) {
    let samples: Vec<_> = codes.words.iter().skip(codes.lane).step_by(codes.stride).copied().collect();
    let x = |k: usize| (k as f64 - m.ti) * m.x_per_sample + m.x0;
    let first = x(0).floor() as usize;
    let end = (x(samples.len()).ceil() as usize).min(width);
    if samples.is_empty() || first >= end {
        return (0, Vec::new(), Vec::new());
    }
    let mut cursor = 0;
    let mut rows = Vec::new();
    let mut sources = Vec::new();
    for column in first..end {
        while cursor < samples.len() && x(cursor) < column as f64 {
            cursor += 1;
        }
        let start = cursor;
        while cursor < samples.len() && x(cursor) < (column + 1) as f64 {
            cursor += 1;
        }
        let join = if start < cursor { start.checked_sub(1) } else { None };
        sources.push(ColumnSource { samples: start..cursor, join });
        let mut lo = i32::MAX;
        let mut hi = i32::MIN;
        if start < cursor {
            for &code in &samples[join.unwrap_or(start)..cursor] {
                let row = (volts(code) * m.y_per_volt + m.y0).round() as i32;
                lo = lo.min(row);
                hi = hi.max(row);
            }
        }
        lo = lo.max(0);
        hi = hi.min(height as i32 - 1);
        rows.push(if lo <= hi { (lo as i16, hi as i16) } else { EMPTY });
    }
    (first, rows, sources)
}
