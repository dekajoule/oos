// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The spans of a frame added into a row-major map (ADR 0083): the portable reference of the kernel `add_spans`.

/// What a span pass drew (oos-ui `fastdraw::whole`): global columns `c0..c1`, every span within rows `rmin..=rmax`,
/// and how many pixels the spans cover. Not empty: at least one pixel.
pub type Drawn = (usize, usize, usize, usize, usize);

/// Whether the row sweep of `rows` x `cols` pixels is worth more than `pixels` scattered pixel writes: about one
/// scattered read-modify-write per eight pixels of the sweep (eight u16 lanes per vector step, a compare and an add
/// each). Only the speed depends on it.
pub fn sweep_pays(rows: usize, cols: usize, pixels: usize) -> bool {
    pixels > rows * cols / 8
}

/// Adds `wgt` to every pixel the spans cover, saturating at `u16::MAX`: rows `lo[c]..=hi[c]` of every global column
/// `c` of `drawn` (none where `lo[c] > hi[c]`). `map` is row-major and holds the band of `w` columns from global column
/// `lo_col` on; `lo` and `hi` are indexed by global column. The rows are those of the map (`spans` clamps them).
///
/// The pixels are added column by column (one scattered read-modify-write each, a row apart in memory) when the spans
/// are short, or row by row over the rows the frame touches when they are long (`sweep_pays`): a branchless pass per
/// row that adds `wgt` where the row lies in the column's span. Both give the same map. A faster version gives the
/// same map for every input that keeps to this contract.
pub fn add_spans(map: &mut [u16], w: usize, lo_col: usize, (lo, hi): (&[i16], &[i16]), drawn: Drawn, wgt: u16) {
    let (c0, c1, rmin, rmax, pixels) = drawn;
    let (b0, b1) = (c0 - lo_col, c1 - lo_col);
    if sweep_pays(rmax - rmin + 1, c1 - c0, pixels) {
        for r in rmin..=rmax {
            let row = &mut map[r * w + b0..r * w + b1];
            let r = r as i16;
            for ((px, &a), &b) in row.iter_mut().zip(&lo[c0..c1]).zip(&hi[c0..c1]) {
                // wgt where a <= r <= b, else 0: no branch per pixel
                let inside = ((a <= r) & (r <= b)) as u16;
                *px = px.saturating_add(wgt & 0u16.wrapping_sub(inside));
            }
        }
    } else {
        add_columns(map, w, lo_col, (lo, hi), (c0, c1), wgt);
    }
}

/// The column path of `add_spans` on its own: `wgt` added to rows `lo[c]..=hi[c]` of every global column `c` of
/// `c0..c1`, one scattered read-modify-write a pixel, column by column. The same map as `add_spans` for the same spans.
pub fn add_columns(
    map: &mut [u16],
    w: usize,
    lo_col: usize,
    (lo, hi): (&[i16], &[i16]),
    (c0, c1): (usize, usize),
    wgt: u16,
) {
    for c in c0..c1 {
        let (a, b) = (lo[c], hi[c]);
        let mut i = a.max(0) as usize * w + c - lo_col;
        for _ in a..=b {
            map[i] = map[i].saturating_add(wgt);
            i += w;
        }
    }
}
