// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The samples of a frame's channels as the software trigger (`trigger_point`) and the statistics of a frame
//! (`framestats::fold_frame`) read them: the decoded frame's vectors, or a frame's read-out words that are decoded only
//! where they are read (`drawpipe`). Both give the same volts, so both give the same answers.

use crate::board::Frame;
use crate::model::Model;
use oos_dsp::edges::near::EdgeSeek;
use std::borrow::Cow;
use std::ops::Range;

/// The answer of `oos_dsp::edges::near::edge_smooth_near`: the edge found, and the nearest edge of either direction.
pub type Near = (Option<f64>, Option<oos_dsp::edges::Edge>);

/// A frame's samples per channel, in volts.
pub trait Samples {
    /// Samples of channel `c`.
    fn len(&self, c: usize) -> usize;
    /// Samples `r` of channel `c` (within `len`).
    fn window(&self, c: usize, r: Range<usize>) -> Cow<'_, [f32]>;
    /// `trig_mean` of all samples of channel `c`.
    fn trig_mean(&self, m: &Model, c: usize) -> f32;
    /// `oos_dsp::edges::near::edge_smooth_near` on all samples of channel `c`: the edge, and the nearest edge of either
    /// direction.
    fn edge_smooth_near(&self, c: usize, pre: usize, seek: EdgeSeek, fits: &dyn Fn(f64) -> bool) -> Near;
    /// Samples `r` of channel `c` handed to `each` in order, in pieces whose lengths are multiples of 8 but the last's
    /// (`framestats` sums them in 8 lanes).
    fn pieces(&self, c: usize, r: Range<usize>, each: &mut dyn FnMut(&[f32]));
}

/// The decoded frame: its channel vectors.
impl Samples for Frame {
    fn len(&self, c: usize) -> usize {
        self.ch[c].len()
    }
    fn window(&self, c: usize, r: Range<usize>) -> Cow<'_, [f32]> {
        Cow::Borrowed(&self.ch[c][r])
    }
    fn trig_mean(&self, m: &Model, c: usize) -> f32 {
        super::record::trig_mean(m, &self.ch[c])
    }
    fn edge_smooth_near(&self, c: usize, pre: usize, seek: EdgeSeek, fits: &dyn Fn(f64) -> bool) -> Near {
        oos_dsp::edges::near::edge_smooth_near(&self.ch[c], pre, seek, fits)
    }
    fn pieces(&self, c: usize, r: Range<usize>, each: &mut dyn FnMut(&[f32])) {
        each(&self.ch[c][r])
    }
}
