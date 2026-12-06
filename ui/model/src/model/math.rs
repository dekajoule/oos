// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Math channels: the FFT scale, and the methods that read and select the math channel the menu edits (their colours
//! are the screen's, `ui.rs`). A new math setting goes here.

use super::*;

/// FFT vertical scale in dB/div.
pub const FFT_DB: [f32; 5] = [1.0, 2.0, 5.0, 10.0, 20.0];

impl Model {
    /// Settings of math channel `k` (the selected one from the edit fields).
    pub fn math_ch(&self, k: usize) -> crate::math::MathCh {
        if k == self.math_sel {
            crate::math::MathCh {
                lin: self.math_lin,
                op: self.math,
                a: self.math_a,
                b: self.math_b,
                scale: self.math_scale,
                fc: self.math_fc,
                bw: self.math_bw,
                offset: self.math_offset,
                win: self.fft_win,
                center: self.fft_center,
                span: self.fft_span,
                vrms: self.fft_vrms,
                unit_fit: self.fft_unit_fit,
            }
        } else {
            self.maths[k]
        }
    }

    /// Changes the FFT band of the selected math channel through one of the setters of `MathCh`, which keep it in range.
    pub fn fft_put(&mut self, f: impl FnOnce(&mut crate::math::MathCh)) {
        let mut c = self.math_ch(self.math_sel);
        f(&mut c);
        (self.fft_center, self.fft_span) = (c.center, c.span);
    }

    /// Whether a Math FFT reads a channel that is on: it needs the samples of deep records, not their min/max pairs
    /// (`deepmeas::want` of oos-ui).
    pub fn fft_needs_raw(&self) -> bool {
        (0..crate::math::NMATH).any(|k| self.math_ch(k).op == MathOp::Fft && self.math_reads_channel(k))
    }

    /// Whether math channel `k` reads a channel that is on, directly or through earlier math channels (a formula's
    /// sources too): its records then come from the acquisition, raw or as min/max pairs.
    pub fn math_reads_channel(&self, k: usize) -> bool {
        self.math_sources(k).into_iter().any(|id| {
            self.ch.get(id).is_some_and(|ch| ch.on)
                || self.earlier_math(k, id).is_some_and(|j| self.math_reads_channel(j))
        })
    }

    /// The source ids math channel `k` reads: its sources A and B as its operation uses them, a formula's sources.
    pub fn math_sources(&self, k: usize) -> Vec<usize> {
        let c = self.math_ch(k);
        match c.op {
            MathOp::Off => Vec::new(),
            MathOp::Expr => crate::math::parse_expr(&self.math_expr[k]).map(|e| e.used_sources).unwrap_or_default(),
            op if op.two_sources() => vec![c.a, c.b],
            _ => vec![c.a],
        }
    }

    /// The math channel source `id` of math channel `k` is, when it is an earlier one (a chain has no loops).
    pub fn earlier_math(&self, k: usize, id: usize) -> Option<usize> {
        let nch = self.ch.len();
        (nch..nch + k.min(crate::math::NMATH)).contains(&id).then(|| id - nch)
    }

    /// Makes math channel `k` the one the menu edits.
    pub fn math_select(&mut self, k: usize) {
        self.maths[self.math_sel] = self.math_ch(self.math_sel);
        self.math_sel = k.min(crate::math::NMATH - 1);
        let c = self.maths[self.math_sel];
        self.math_lin = c.lin;
        (
            self.math,
            self.math_a,
            self.math_b,
            self.math_scale,
            self.math_fc,
            self.math_bw,
            self.math_offset,
            self.fft_win,
        ) = (c.op, c.a, c.b, c.scale, c.fc, c.bw, c.offset, c.win);
        (self.fft_center, self.fft_span, self.fft_vrms, self.fft_unit_fit) = (c.center, c.span, c.vrms, c.unit_fit);
    }

    /// Sets the selected math channel's FFT unit (Vrms or dBV). A change on an FFT starts the vertical scale over in
    /// the new unit, as a new unit's steps are others: 10 dB/div at +20 dBV on top, or the source's V/div with 0 Vrms
    /// on the bottom line. A setup writes the unit before `math_scale` and `math_offset`, so it keeps its own.
    pub fn fft_put_unit(&mut self, vrms: bool) {
        if vrms == self.fft_vrms {
            return;
        }
        self.fft_vrms = vrms;
        if self.math != MathOp::Fft {
            return;
        }
        self.math_offset = 0.0;
        self.math_scale = self.fft_unit_scale(self.math_sel);
        self.fft_unit_fit = true;
    }

    /// The scale `fft_put_unit` starts FFT `k` at: from its source channel's V/div, or 1 V/div for another source. The
    /// screen then refits it to the source's own V/div (`MathCh::unit_fit`, `math_fit_tick` of oos-ui): the model does
    /// not hold the references.
    pub fn fft_unit_scale(&self, k: usize) -> usize {
        let c = self.math_ch(k);
        let vpd = self.ch.get(c.a).map_or(1.0, |ch| f64::from(ch.volts_per_div()));
        crate::math::fft_start_scale(c.vrms, vpd)
    }
}
