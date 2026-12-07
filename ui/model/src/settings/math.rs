// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The math settings of the selected math channel that are one value each: the FFT window and the filters'
//! frequencies. Their commands are `:MATH<n>:...` (scpi/math.rs), which reads and sets channel n as if it were the
//! selected one; their rows the Math menu (ui/setting_items.rs). The slices are the places of `store::setup_text`
//! that write them, so the keys of a setup file keep their order.
//!
//! Still written out by hand: `math` (the menu offers the operators of the category the menu shows, `:OPERator?`
//! answers `OFF` that `:OPERator` does not take, `:DISPlay`, `:FFT:SOURce`, `:FFT:SCALe` and `:FILTer:TYPE` set it
//! too), `math_a` and `math_b` (the menu offers the sources the channel may use; `:SOURce1` and `:SOURce2` refuse an
//! empty reference with -230), `math_scale` (an index into the dB steps under FFT and into the volt steps otherwise;
//! `:SCALe` sets the nearest step of the operator's), `math_offset` (the menu shows divisions with two decimals and
//! steps by 0.1 without a limit, `:OFFSet` keeps it within 1e9), `math_lin` (one key for the menu rows A and B),
//! `math_sel` (the menu swaps the channels' settings, `Model::math_select`; a setup only sets the number),
//! `math_expr<N>`, `math_window`, and the other channels, `m<N>.*`: one block per channel under other keys (`op`,
//! `win`, ...), which an indexed row would carry for three of their nine fields.

use super::{spectrum, Arg, Choice, Resets, Scpi, Setting, Ty, Unknown, Val};
use crate::math::{FFT_MAX_HZ, WINDOWS};
use crate::model::{decades, ladder_step, si_short, step_index, time_ladder};

/// The slices, in the order of the docs table.
pub const SLICES: [&[Setting]; 4] = [&FFT_UNIT, &WINDOW_BW, &FFT_RANGE, &FC];

/// What a change of a row of this table makes start over, unless the row says otherwise: a math trace is measured like
/// a channel.
const RESETS: Resets = Resets::Statistics;

/// Why the filters' frequencies have no command of their own.
const CORNERS: &str = "set through `:MATH<n>:FILTer:W1` and `:W2`, the corner frequencies (below)";

/// The windows of `WINDOWS` by their place: their word in a setup, their keyword of `:FFT:WINDow`, their name.
pub const WINDOWS_CHOICES: [Choice; 5] = [
    Choice { store: "Rect", scpi: "RECTangle", label: "Rect" },
    Choice { store: "Hann", scpi: "HANNing", label: "Hann" },
    Choice { store: "Hamming", scpi: "HAMMing", label: "Hamming" },
    Choice { store: "Blackman", scpi: "BLACkman", label: "Blackman" },
    Choice { store: "Flattop", scpi: "FLATtop", label: "Flattop" },
];

/// The FFT's vertical units: their word in a setup, their keyword of `:FFT:UNIT`, their name.
pub const FFT_UNIT_CHOICES: [Choice; 2] =
    [Choice { store: "dBV", scpi: "DB", label: "dBV" }, Choice { store: "Vrms", scpi: "VRMS", label: "Vrms" }];

/// Written after `math`, before `math_scale` and `math_offset`: a new unit starts them over (`Model::fft_put_unit`), and
/// a setup's own follow it.
pub const FFT_UNIT: [Setting; 1] = [Setting {
    key: "fft_unit",
    scpi: Scpi::Cmd("FFT:UNIT"),
    ty: Ty::Choice(&FFT_UNIT_CHOICES, Unknown::Value, Arg::Keyword),
    label: "Unit",
    #[cfg(test)]
    doc: "The FFT's vertical unit: dBV (1 Vrms is 0 dBV, the scale in dB/div) or Vrms (linear, the scale in V/div, 0 \
          Vrms on the bottom line). A new unit starts the FFT's scale and offset over: 10 dB/div with +20 dBV on top, \
          or the source's V/div.",
    resets: RESETS,
    accept: None,
    step: None,
    get: |m, _| Val::Index(usize::from(m.fft_vrms)),
    put: |m, _, v| m.fft_put_unit(v.index() == 1),
}];

/// Written after `math_offset`.
pub const WINDOW_BW: [Setting; 2] = [
    Setting {
        key: "fft_win",
        scpi: Scpi::Cmd("FFT:WINDow"),
        ty: Ty::Choice(&WINDOWS_CHOICES, Unknown::Value, Arg::Keyword),
        label: "Window",
        #[cfg(test)]
        doc: "The window the FFT multiplies the record with before the transform.",
        resets: RESETS,
        accept: None,
        step: None,
        get: |m, _| Val::Index(WINDOWS.iter().position(|&w| w == m.fft_win).unwrap_or(0)),
        put: |m, _, v| m.fft_win = WINDOWS[v.index()],
    },
    Setting {
        key: "math_bw",
        scpi: Scpi::none(CORNERS),
        ty: Ty::Hertz { ladder: freq_step },
        label: "Bandwidth",
        #[cfg(test)]
        doc: "The width of the band of the band-pass and band-stop filters. The menu steps 1-2-5 in periods.",
        resets: RESETS,
        accept: None,
        step: None,
        get: |m, _| Val::F32(m.math_bw),
        put: |m, _, v| m.math_bw = v.secs(),
    },
];

/// Why the FFT's centre and span have no command of their own.
const RANGE: &str = "set through `:MATH<n>:FFT:HCENter`, `:HSCale`, `:FREQuency:STARt` and `:END`, each of which \
                     moves the others (below)";

/// The span's value on the screen: 0 is the whole band.
fn span_shown(f: f64) -> String {
    if f > 0.0 {
        si_short(f, "Hz")
    } else {
        "Full".into()
    }
}

/// One step of the span on the 1-2-5 ladder from `FFT_MIN_SPAN` (10 Hz) to 5 GHz with Full (0) in front.
fn span_step(f: f64, d: i32) -> f64 {
    ladder_step(&decades(1, 10, true), f, d, 0)
}

/// Written after `math_bw`.
pub const FFT_RANGE: [Setting; 2] = [
    Setting {
        key: "fft_center",
        scpi: Scpi::none(RANGE),
        ty: Ty::Real { range: Some((0.0, FFT_MAX_HZ)), shown: |f| si_short(f, "Hz") },
        label: "Centre",
        #[cfg(test)]
        doc: "The frequency at the middle of the FFT's screen, while a span is set. The menu steps 1-2-5.",
        resets: RESETS,
        accept: None,
        step: Some(|m, _, d| Val::F64(spectrum::freq_step(m.fft_center, d))),
        get: |m, _| Val::F64(m.fft_center),
        put: |m, _, v| m.fft_put(|c| c.fft_put_center(v.real())),
    },
    Setting {
        key: "fft_span",
        scpi: Scpi::none(RANGE),
        ty: Ty::Real { range: Some((0.0, FFT_MAX_HZ)), shown: span_shown },
        label: "Span",
        #[cfg(test)]
        doc: "The band the FFT's screen spans around the centre; Full (0) shows 0 to half the sample rate. The menu \
              steps 1-2-5 from 10 Hz after Full, as the stock's commands do not go below 10 Hz.",
        resets: RESETS,
        accept: None,
        step: Some(|m, _, d| Val::F64(span_step(m.fft_span, d))),
        get: |m, _| Val::F64(m.fft_span),
        put: |m, _, v| m.fft_put(|c| c.fft_put_span(v.real())),
    },
];

/// Written after `math_scale`.
pub const FC: [Setting; 1] = [Setting {
    key: "math_fc",
    scpi: Scpi::none(CORNERS),
    ty: Ty::Hertz { ladder: freq_step },
    label: "Frequency",
    #[cfg(test)]
    doc: "The cut-off frequency of the low- and high-pass filters, the centre of the band filters. The menu steps \
          1-2-5 in periods.",
    resets: RESETS,
    accept: None,
    step: None,
    get: |m, _| Val::F32(m.math_fc),
    put: |m, _, v| m.math_fc = v.secs(),
}];

/// One step of a frequency on the 1-2-5 ladder of its period, from the nearest period (the first one at the start
/// when the period is longer than all); a step up is a shorter period.
fn freq_step(f: f32, d: i32) -> f32 {
    let l = time_ladder();
    let per = 1.0 / f.max(1e-6);
    let i = l.iter().position(|&x| x >= per * 0.999).unwrap_or(0);
    1.0 / l[step_index(i, l.len(), -d)]
}
