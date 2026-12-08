// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Records of 16-bit little-endian words with the channels interleaved (LE16), kept as codes (ADR 0083): where a
//! channel's codes lie (`Lane`), how a code becomes volts (`Scale`, `volt`, `lane_volts_into`) and the trigger
//! refinement that decodes only the samples it searches (`refine_lane`). These are the portable references; a board
//! that decodes its records its own way holds that to them with a test in its module. The layout and the scale are
//! data the board gives; nothing here names a register or a board.

use crate::edges::near::{edge_near_window, edge_smooth_in, near_window, EdgeSeek};
use crate::edges::Edge;
use std::ops::Range;

/// One channel of a record: word `word` of every group of `stride` words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lane {
    pub stride: usize,
    pub word: usize,
}

impl Lane {
    /// Samples of the lane in the record `bytes`: a short last group still holds the lane's word when it reaches it, an
    /// odd byte at the end is no word.
    pub fn len(self, bytes: &[u8]) -> usize {
        let words = bytes.len() / 2;
        if self.word < words {
            (words - self.word).div_ceil(self.stride)
        } else {
            0
        }
    }

    /// Code of sample `i` of the lane.
    #[inline]
    pub fn code(self, bytes: &[u8], i: usize) -> u16 {
        let j = 2 * (i * self.stride + self.word);
        u16::from_le_bytes([bytes[j], bytes[j + 1]])
    }
}

/// How a channel's codes become volts: `(code - zero) * per_code - offset`, in f32.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    /// the code at the channel's offset
    pub zero: u16,
    /// volts per code (negative turns the trace over)
    pub per_code: f32,
    pub offset: f32,
}

/// Volts of the code `x`: the difference to `zero` is exact (in i32, and in f32 below 2^24), then one multiply and
/// one subtract, each rounded once.
#[inline]
pub fn volt(x: u16, s: Scale) -> f32 {
    (x as i32 - s.zero as i32) as f32 * s.per_code - s.offset
}

/// Volts of samples `r` of `lane` in the record `bytes` into `out` (cleared first): `volt` of each, in one pass. A
/// batch is any range of samples; `out` keeps its room from one call to the next.
pub fn lane_volts_into(bytes: &[u8], lane: Lane, r: Range<usize>, s: Scale, out: &mut Vec<f32>) {
    out.clear();
    out.reserve(r.len());
    // the group size as a constant keeps the loop over whole groups vectorised
    match (lane.stride, lane.word < lane.stride) {
        (1, true) => lane_groups::<2>(bytes, lane, r, s, out),
        (2, true) => lane_groups::<4>(bytes, lane, r, s, out),
        (4, true) => lane_groups::<8>(bytes, lane, r, s, out),
        _ => out.extend(r.map(|i| volt(lane.code(bytes, i), s))),
    }
}

/// `lane_volts_into` with groups of `G` bytes (`lane.stride` words): the samples in whole groups in one pass, then the
/// one a short last group holds.
fn lane_groups<const G: usize>(bytes: &[u8], lane: Lane, r: Range<usize>, s: Scale, out: &mut Vec<f32>) {
    let j = 2 * lane.word;
    let (groups, _) = bytes.get(r.start * G..).unwrap_or_default().as_chunks::<G>();
    let whole = groups.len().min(r.len());
    out.resize(whole, 0.0);
    for (d, g) in out.iter_mut().zip(&groups[..whole]) {
        *d = volt(u16::from_le_bytes([g[j], g[j + 1]]), s);
    }
    out.extend((r.start + whole..r.end).map(|i| volt(lane.code(bytes, i), s)));
}

/// The answer of `refine_lane`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Refined {
    /// the edge of the set direction nearest the hardware trigger point
    pub edge: Option<f64>,
    /// the nearest edge of either direction (for the trigger statistics)
    pub any: Option<Edge>,
    /// the near window could not decide: the whole lane was decoded and searched
    pub wide: bool,
}

/// The trigger refinement of a dense record from the codes of its trigger source: the answer of
/// `edges::near::edge_smooth_near` (every time accepted) on the `n` decoded samples, bit for bit, while only the near
/// window around `pre` (`edges::near::near_window`) is decoded. All `n` samples are decoded and searched only where the
/// near search cannot decide; a `span` within the near window and a bounded one (`EdgeSeek::near`: AC and LF-reject
/// coupling, whatever the smoothing) are always answered from it.
///
/// `decode(r, v)` puts the volts of samples `r` into `v` (cleared first): `lane_volts_into` is the reference, a
/// board's own decode gives the same volts. `v` is the scratch the samples are decoded into.
pub fn refine_lane(
    mut decode: impl FnMut(Range<usize>, &mut Vec<f32>),
    n: usize,
    pre: usize,
    seek: EdgeSeek,
    v: &mut Vec<f32>,
) -> Refined {
    let (a, b) = near_window(pre, n, seek);
    decode(a..b, v);
    if let Some((edge, any)) = edge_near_window(v, a, n, pre, seek, |_| true) {
        return Refined { edge, any, wide: false };
    }
    // the near search ran on the same samples within the near window and could not decide: the wide search
    decode(0..n, v);
    let (edge, any) = edge_smooth_in(v, 0, n, pre, seek, |_| true);
    Refined { edge, any, wide: true }
}

#[cfg(test)]
mod tests;
