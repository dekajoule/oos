// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The per-frame measurements of a frame the workers draw from its read-out words (`draw_frame_codes`): the software
//! trigger and the statistics (`framestats::fold_frame_in`) read the frame's codes through `CodeSamples`, decoded only
//! where they read them (the trigger's near window, the screen window of a measured channel in pieces of
//! `PIECE` samples), with the board's decode: the same volts as the decoded frame, so the same statistics bit for bit.
//! A measurement view no longer turns the codes path off for the picture.

use crate::board::pipe::CodeLayout;
use crate::fastdraw::EdgeSeek;
use crate::model::*;
use std::borrow::Cow;
use std::ops::Range;

/// Samples a piece of `CodeSamples::pieces` holds: 16 KiB of f32, within the first-level cache, a multiple of the
/// statistics' 8 lanes.
const PIECE: usize = 4096;

thread_local! {
    /// the decoded piece (`CodeSamples::pieces`)
    static PIECES: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
    /// the trigger source's volts the edge search decodes (`CodeSamples::edge_smooth_near`)
    static NEAR: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The per-frame measurements of frame `i` of batch `b` (its fields `f`, its samples `s`: decoded or read-out words)
/// folded into `a`'s statistics; the batch's newest record into statistics of its own (its copy is the screen's record,
/// measured there too).
pub(super) fn fold(
    a: &mut super::Acc,
    b: &super::Batch,
    i: usize,
    f: &crate::board::Frame,
    s: &(impl crate::wave::Samples + ?Sized),
    m: &Model,
    counters: &super::Counters,
) {
    let folded = if b.newest.is_some_and(|n| n.0 == i) {
        let mut one: crate::framestats::Folds = a.folds.iter().map(|x| (x.0, Default::default())).collect();
        let counted = crate::framestats::fold_frame_in(f, s, m, &mut one);
        if counted {
            a.newest.push((b.seq0 + i as u64, one));
        }
        counted
    } else {
        crate::framestats::fold_frame_in(f, s, m, &mut a.folds)
    };
    if folded {
        super::Counters::add(&counters.measured, 1);
    }
}

/// A frame's channels in its read-out `bytes` (`lay`), as `wave::Samples`.
pub(super) struct CodeSamples<'a> {
    pub bytes: &'a [u8],
    pub lay: &'a CodeLayout,
}

impl CodeSamples<'_> {
    /// Volts of samples `r` of channel `c` into `v` (cleared first), with the board's decode loop.
    fn decode(&self, c: usize, r: Range<usize>, v: &mut Vec<f32>) {
        let ch = self.lay.channel(self.bytes, c);
        (self.lay.volts)(self.bytes, ch.stride, ch.word, r.start, r.end, ch.affine, v)
    }
}

impl crate::wave::Samples for CodeSamples<'_> {
    fn len(&self, c: usize) -> usize {
        self.lay.channel(self.bytes, c).n
    }

    fn window(&self, c: usize, r: Range<usize>) -> Cow<'_, [f32]> {
        let mut v = Vec::new();
        self.decode(c, r, &mut v);
        Cow::Owned(v)
    }

    fn trig_mean(&self, m: &Model, c: usize) -> f32 {
        // `wave::trig_mean` is 0 without AC or LF-reject coupling, whatever the samples
        match m.trig_coupling() {
            TrigCoup::Ac | TrigCoup::LfReject => super::refine::trig_mean_codes(m, &self.lay.channel(self.bytes, c)),
            TrigCoup::Dc | TrigCoup::HfReject => 0.0,
        }
    }

    /// As `oos_dsp::codes::refine_lane` for the drawing: the near window decoded first, all samples only where the
    /// near search cannot decide (`edge_near_window` is `edge_smooth_near`'s first step, on the same samples).
    fn edge_smooth_near(&self, c: usize, pre: usize, seek: EdgeSeek, fits: &dyn Fn(f64) -> bool) -> Option<f64> {
        use oos_dsp::edges::near::{edge_near_window, near_window};
        let n = self.lay.channel(self.bytes, c).n;
        NEAR.with(|v| {
            let v = &mut *v.borrow_mut();
            let (a, b) = near_window(pre, n, seek);
            self.decode(c, a..b, v);
            if let Some((edge, _)) = edge_near_window(v, a, n, pre, seek, fits) {
                return edge;
            }
            self.decode(c, 0..n, v);
            crate::fastdraw::edge_smooth(v, pre, seek, fits).0
        })
    }

    fn pieces(&self, c: usize, r: Range<usize>, each: &mut dyn FnMut(&[f32])) {
        PIECES.with(|v| {
            let v = &mut *v.borrow_mut();
            let mut a = r.start;
            while a < r.end {
                let b = (a + PIECE).min(r.end);
                self.decode(c, a..b, v);
                each(v);
                a = b;
            }
        })
    }
}
