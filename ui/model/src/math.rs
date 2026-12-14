// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Math channel operations (computed by oos-dsp).

use oos_dsp::linecode::{self, Gate};
pub use oos_dsp::math::Window;
use oos_dsp::math::{binary, unary, Op1, Op2};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MathOp {
    Off,
    Add,
    Sub,
    Mul,
    Div,
    Intg,
    Diff,
    Abs,
    Sqrt,
    Lg,
    Ln,
    Exp,
    /// A x + B
    Lin,
    /// a formula over the channels (`oos_dsp::expr`)
    Expr,
    Lpf,
    Hpf,
    Bpf,
    Bsf,
    Fft,
    Fir,
    And,
    Or,
    Xor,
    Nand,
    Nor,
    Not,
    A2d,
    D2a,
    Conv,
    Unnrzi,
}

/// Math menu categories: Arithmetic, Function, Filter, Logic, Convert.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MathFamily {
    Arith,
    Fn,
    Filter,
    Logic,
    Convert,
}

impl MathFamily {
    pub const ALL: [MathFamily; 5] =
        [MathFamily::Arith, MathFamily::Fn, MathFamily::Filter, MathFamily::Logic, MathFamily::Convert];

    pub fn name(self) -> &'static str {
        match self {
            MathFamily::Arith => "Arithmetic",
            MathFamily::Fn => "Function",
            MathFamily::Filter => "Filter",
            MathFamily::Logic => "Logic",
            MathFamily::Convert => "Convert",
        }
    }

    /// Operations of this category (not Off).
    pub const fn ops(self) -> &'static [MathOp] {
        match self {
            MathFamily::Arith => &[MathOp::Add, MathOp::Sub, MathOp::Mul, MathOp::Div, MathOp::Conv],
            MathFamily::Fn => &[
                MathOp::Intg,
                MathOp::Diff,
                MathOp::Abs,
                MathOp::Sqrt,
                MathOp::Lg,
                MathOp::Ln,
                MathOp::Exp,
                MathOp::Lin,
                MathOp::Expr,
            ],
            MathFamily::Filter => &[MathOp::Lpf, MathOp::Hpf, MathOp::Bpf, MathOp::Bsf, MathOp::Fir, MathOp::Fft],
            MathFamily::Logic => &[MathOp::And, MathOp::Or, MathOp::Xor, MathOp::Nand, MathOp::Nor, MathOp::Not],
            MathFamily::Convert => &[MathOp::A2d, MathOp::D2a, MathOp::Unnrzi],
        }
    }
}

/// Every operation: Off, then the operations of each category in menu order.
pub const MATH_OPS: [MathOp; 30] = {
    let mut all = [MathOp::Off; 30];
    let (mut n, mut f) = (1, 0);
    while f < MathFamily::ALL.len() {
        let ops = MathFamily::ALL[f].ops();
        let mut i = 0;
        while i < ops.len() {
            all[n] = ops[i];
            (n, i) = (n + 1, i + 1);
        }
        f += 1;
    }
    assert!(n == all.len());
    all
};

/// Math channels (8, math on math).
pub const NMATH: usize = 8;
/// Keep existing CH and Math setup indices stable; references follow M8.
pub const MATH_REF_BASE: usize = crate::model::NCH + NMATH;
pub const MATH_SOURCES: usize = MATH_REF_BASE + crate::model::NREF;

/// Name of a math source: 0..3 = CH1..CH4, 4.. = M1..M8.
pub fn src_name(i: usize) -> String {
    if i < 4 {
        format!("CH{}", i + 1)
    } else if i < MATH_REF_BASE {
        format!("M{}", i - 3)
    } else {
        format!("R{}", i - MATH_REF_BASE + 1)
    }
}

pub fn parse_expr(text: &str) -> Result<oos_dsp::expr::Expr, String> {
    let names: Vec<_> = (0..MATH_SOURCES).map(src_name).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    oos_dsp::expr::Expr::parse_sources(text, &names)
}

pub const WINDOWS: [Window; 5] = [Window::Rect, Window::Hann, Window::Hamming, Window::Blackman, Window::Flattop];

impl MathOp {
    pub fn name(self) -> &'static str {
        match self {
            MathOp::Off => "Off",
            MathOp::Add => "A+B",
            MathOp::Sub => "A-B",
            MathOp::Mul => "AxB",
            MathOp::Div => "A/B",
            MathOp::Intg => "Intg",
            MathOp::Diff => "Diff",
            MathOp::Abs => "Abs",
            MathOp::Sqrt => "Sqrt",
            MathOp::Lg => "Lg",
            MathOp::Ln => "Ln",
            MathOp::Lin => "Ax+B",
            MathOp::Expr => "Formula",
            MathOp::Exp => "Exp",
            MathOp::Lpf => "Low-pass",
            MathOp::Hpf => "High-pass",
            MathOp::Bpf => "Band-pass",
            MathOp::Bsf => "Band-stop",
            MathOp::Fft => "FFT",
            MathOp::Fir => "FIR",
            MathOp::And => "AND",
            MathOp::Or => "OR",
            MathOp::Xor => "XOR",
            MathOp::Nand => "NAND",
            MathOp::Nor => "NOR",
            MathOp::Not => "NOT",
            MathOp::A2d => "A2D",
            MathOp::D2a => "D2A",
            MathOp::Conv => "Conv",
            MathOp::Unnrzi => "NRZI inv",
        }
    }
    pub fn family(self) -> MathFamily {
        match self {
            MathOp::Off | MathOp::Add | MathOp::Sub | MathOp::Mul | MathOp::Div | MathOp::Conv => MathFamily::Arith,
            MathOp::Intg
            | MathOp::Diff
            | MathOp::Abs
            | MathOp::Sqrt
            | MathOp::Lg
            | MathOp::Ln
            | MathOp::Exp
            | MathOp::Lin
            | MathOp::Expr => MathFamily::Fn,
            MathOp::Lpf | MathOp::Hpf | MathOp::Bpf | MathOp::Bsf | MathOp::Fir | MathOp::Fft => MathFamily::Filter,
            MathOp::And | MathOp::Or | MathOp::Xor | MathOp::Nand | MathOp::Nor | MathOp::Not => MathFamily::Logic,
            MathOp::A2d | MathOp::D2a | MathOp::Unnrzi => MathFamily::Convert,
        }
    }
    pub fn two_sources(self) -> bool {
        matches!(
            self,
            MathOp::Add
                | MathOp::Sub
                | MathOp::Mul
                | MathOp::Div
                | MathOp::And
                | MathOp::Or
                | MathOp::Xor
                | MathOp::Nand
                | MathOp::Nor
                | MathOp::Conv
        )
    }
    pub fn unit(self) -> &'static str {
        match self {
            MathOp::Mul => "V\u{b2}",
            MathOp::Div | MathOp::Lg | MathOp::Ln | MathOp::Exp | MathOp::Expr => "",
            MathOp::Intg => "Vs",
            MathOp::Diff => "V/s",
            MathOp::Fft => "dB",
            _ => "V",
        }
    }
    /// Label of the formula, e.g. "CH1 + CH2", "Intg(M1)" (sources as `src_name` indices).
    pub fn formula(self, a: usize, b: usize) -> String {
        let (a, b) = (src_name(a), src_name(b));
        match self {
            MathOp::Add => format!("{} + {}", a, b),
            MathOp::Sub => format!("{} - {}", a, b),
            MathOp::Mul => format!("{} x {}", a, b),
            MathOp::Div => format!("{} / {}", a, b),
            MathOp::And => format!("{} AND {}", a, b),
            MathOp::Or => format!("{} OR {}", a, b),
            MathOp::Xor => format!("{} XOR {}", a, b),
            MathOp::Nand => format!("{} NAND {}", a, b),
            MathOp::Nor => format!("{} NOR {}", a, b),
            MathOp::Conv => format!("Conv({}, {})", a, b),
            op => format!("{}({})", op.name(), a),
        }
    }
    /// Filters with a corner/centre frequency; band filters also have a bandwidth.
    pub fn has_fc(self) -> bool {
        matches!(self, MathOp::Lpf | MathOp::Hpf | MathOp::Bpf | MathOp::Bsf | MathOp::Fir)
    }
    pub fn has_bw(self) -> bool {
        matches!(self, MathOp::Bpf | MathOp::Bsf)
    }
}

/// The highest FFT stop frequency (Hz): what the stock firmware of a DHO804 takes (verified on the unit; the stock's
/// manual gives 1 GHz, which the DHO804 clamps to this).
pub const FFT_MAX_HZ: f64 = 625e6;
/// The narrowest FFT span other than 0 (Hz): the stop frequency stays at least this far above the start, as on the
/// stock firmware (verified on the unit).
pub const FFT_MIN_SPAN: f64 = 10.0;

/// One math channel's settings.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct MathCh {
    pub op: MathOp,
    pub a: usize,
    pub b: usize,
    pub scale: usize,
    pub fc: f32,
    pub bw: f32,
    pub offset: f32,
    pub win: Window,
    /// A and B of Ax+B
    pub lin: (f32, f32),
    /// FFT: the frequency at the middle of the screen and the band the screen spans (Hz); a span of 0 shows the whole
    /// band from 0 to half the sample rate, and the centre is then not used
    pub center: f64,
    pub span: f64,
    /// FFT: the vertical unit is Vrms (a linear scale, `scale` an index into `math_scales`), else dBV (`FFT_DB`)
    pub vrms: bool,
    /// FFT: a new unit started the scale from the source channel (`Model::fft_put_unit`), and the screen refits it to
    /// the source's own V/div on its next frame (a reference's too) unless a scale is set first; not stored
    pub unit_fit: bool,
}

impl Default for MathCh {
    fn default() -> MathCh {
        MathCh {
            op: MathOp::Off,
            a: 0,
            b: 1,
            scale: 3,
            fc: 10e3,
            bw: 2e3,
            offset: 0.0,
            win: Window::Hann,
            lin: (1.0, 0.0),
            center: 0.0,
            span: 0.0,
            vrms: false,
            unit_fit: false,
        }
    }
}

/// The FFT's band. Every setter keeps it within 0 and `FFT_MAX_HZ` and at least `FFT_MIN_SPAN` wide, clamping
/// without an error as the stock firmware of a DHO804 does (verified on the unit): a new span keeps the centre and
/// moves it only as far as the band needs, a new centre keeps itself and narrows the span.
impl MathCh {
    /// Whether `scale` is a step of `FFT_DB` (an FFT in dBV) rather than of `math_scales` (a waveform, an FFT in Vrms).
    pub fn scale_in_db(&self) -> bool {
        self.op == MathOp::Fft && !self.vrms
    }

    /// The scale per division: dB in dBV (`FFT_DB`), else volts (`math_scales`, Vrms for an FFT).
    pub fn scale_value(&self) -> f64 {
        if self.scale_in_db() {
            let db = crate::model::FFT_DB;
            f64::from(db[self.scale.min(db.len() - 1)])
        } else {
            let v = math_scales();
            v[self.scale.min(v.len() - 1)]
        }
    }

    /// The band the FFT shows, start and stop in Hz: 0 to `nyquist` while the span is 0.
    pub fn fft_band(&self, nyquist: f64) -> (f64, f64) {
        if self.span > 0.0 {
            (self.center - self.span / 2.0, self.center + self.span / 2.0)
        } else {
            (0.0, nyquist)
        }
    }

    /// A span of `s` Hz around the centre; 0 or less shows the whole band again. The commands keep it at least
    /// `FFT_MIN_SPAN` wide before they call this.
    pub fn fft_put_span(&mut self, s: f64) {
        if s.is_nan() || s <= 0.0 {
            self.span = 0.0;
            return;
        }
        self.span = s.min(FFT_MAX_HZ);
        self.center = self.center.clamp(self.span / 2.0, FFT_MAX_HZ - self.span / 2.0);
    }

    /// A centre of `c` Hz; the span narrows where the band would leave 0 .. `FFT_MAX_HZ`. While the whole band is
    /// shown the centre is only kept.
    pub fn fft_put_center(&mut self, c: f64) {
        let half = if self.span > 0.0 { FFT_MIN_SPAN / 2.0 } else { 0.0 };
        self.center = if c.is_nan() { self.center } else { c.clamp(half, FFT_MAX_HZ - half) };
        if self.span > 0.0 {
            self.span = self.span.min(2.0 * self.center).min(2.0 * (FFT_MAX_HZ - self.center));
        }
    }

    /// The band from `lo` to `hi` Hz, the stop first clamped to the range and the start then to below the stop.
    pub fn fft_put_band(&mut self, lo: f64, hi: f64) {
        let hi = hi.clamp(FFT_MIN_SPAN, FFT_MAX_HZ);
        let lo = lo.clamp(0.0, hi - FFT_MIN_SPAN);
        (self.center, self.span) = ((lo + hi) / 2.0, hi - lo);
    }
}

/// The scale an FFT starts at in its unit (a new unit, Auto scale): 10 dB/div in dBV; in Vrms the step of
/// `math_scales` nearest the source's `vpd` volts per division.
pub fn fft_start_scale(vrms: bool, vpd: f64) -> usize {
    if !vrms {
        return MathCh::default().scale;
    }
    let steps = math_scales();
    let far = |s: f64| (s.ln() - vpd.max(1e-12).ln()).abs();
    (0..steps.len()).min_by(|&a, &b| far(steps[a]).total_cmp(&far(steps[b]))).unwrap_or(0)
}

/// The math waveform (not for FFT/Off); `fc` = filter corner/centre frequency, `bw` = band filter bandwidth.
pub fn compute(op: MathOp, a: &[f32], b: &[f32], dt: f64, fc: f64, bw: f64) -> Vec<f32> {
    match op {
        MathOp::Add => binary(Op2::Add, a, b),
        MathOp::Sub => binary(Op2::Sub, a, b),
        MathOp::Mul => binary(Op2::Mul, a, b),
        MathOp::Div => binary(Op2::Div, a, b),
        MathOp::Intg => unary(Op1::Intg, a, dt),
        MathOp::Diff => unary(Op1::Diff, a, dt),
        MathOp::Abs => unary(Op1::Abs, a, dt),
        MathOp::Sqrt => unary(Op1::Sqrt, a, dt),
        MathOp::Lg => unary(Op1::Lg, a, dt),
        MathOp::Ln => unary(Op1::Ln, a, dt),
        // applied by the caller, which knows A and B
        MathOp::Lin | MathOp::Expr => a.to_vec(),
        MathOp::Exp => unary(Op1::Exp, a, dt),
        MathOp::Lpf => unary(Op1::Lowpass(fc), a, dt),
        MathOp::Hpf => unary(Op1::Highpass(fc), a, dt),
        MathOp::Bpf => unary(Op1::Bandpass(fc, bw), a, dt),
        MathOp::Bsf => unary(Op1::Bandstop(fc, bw), a, dt),
        MathOp::Off | MathOp::Fft => Vec::new(),
        MathOp::Fir => linecode::fir_lowpass(a, dt, fc),
        MathOp::And => linecode::gate(a, b, Gate::And),
        MathOp::Or => linecode::gate(a, b, Gate::Or),
        MathOp::Xor => linecode::gate(a, b, Gate::Xor),
        MathOp::Nand => linecode::gate(a, b, Gate::Nand),
        MathOp::Nor => linecode::gate(a, b, Gate::Nor),
        MathOp::Not => linecode::not(a),
        MathOp::A2d => linecode::a2d(a),
        MathOp::D2a => linecode::d2a(a),
        MathOp::Conv => linecode::conv(a, b),
        MathOp::Unnrzi => linecode::unnrzi(a),
    }
}

/// 1-2-5 scale ladder for the math channel: 1 n .. 1 G (units per division).
pub fn math_scales() -> Vec<f64> {
    let mut v = Vec::new();
    let mut d = 1e-9;
    while d < 2e9 {
        for m in [1.0, 2.0, 5.0] {
            v.push(d * m);
        }
        d *= 10.0;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_op_has_a_category() {
        for &op in &MATH_OPS {
            if op == MathOp::Off {
                continue;
            }
            assert!(op.family().ops().contains(&op), "{:?} not listed under {:?}", op, op.family());
        }
        let n: usize = MathFamily::ALL.iter().map(|f| f.ops().len()).sum();
        assert_eq!(n, MATH_OPS.len() - 1);
    }
}
