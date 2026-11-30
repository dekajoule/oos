// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What the plot area shows (the scope or an analyser page) and the choices of the analyser pages: eye placement,
//! power, magnetic, inverter and double-pulse modes. The setting of a new analyser page goes here.

/// What the plot area shows: the scope traces, or one of the analysers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AView {
    Scope,
    Spectrum,
    Eye,
    Power,
    Bode,
    /// bandwidth test: step response of the front end (ui/bwtest.rs)
    Step,
    Magnetic,
    Inverter,
    Dpt,
}

impl AView {
    /// Every view (the tests check each analyser page against it).
    #[cfg(any(test, feature = "testkit"))]
    pub const ALL: [AView; 9] = [
        AView::Scope,
        AView::Spectrum,
        AView::Eye,
        AView::Power,
        AView::Bode,
        AView::Step,
        AView::Magnetic,
        AView::Inverter,
        AView::Dpt,
    ];

    /// The views a setup keeps (`view = <word>`): every one but the bandwidth test, a procedure and not a page to come
    /// back to. A new analyser page goes here too (ui/analysers.rs checks it).
    pub const STORED: [AView; 8] = [
        AView::Scope,
        AView::Spectrum,
        AView::Eye,
        AView::Power,
        AView::Bode,
        AView::Magnetic,
        AView::Inverter,
        AView::Dpt,
    ];
}

/// Where the eye is drawn. The full page is the default. Side and Under are extra panes and leave that page available.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EyePlace {
    /// The eye fills the plot: the figures, the jitter column and the charts.
    Full,
    /// A pane to the right of the trace.
    Side,
    /// A pane under the trace.
    Under,
}

/// Power analysis page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PowerMode {
    Quality,
    Harmonics,
    Switching,
    Ripple,
    /// C = q / v over the turn-on record
    Capacitance,
    /// rail overshoot, undershoot, DC and turn-on maximum
    Rail,
}

/// Magnetic plot: current against flux linkage, or B against H when the core is set.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MagPlot {
    IPsi,
    BH,
}

/// Inverter page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InvPage {
    Dq0,
    Mech,
}

/// Where the inverter takes its angle.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InvAngle {
    /// θ from the phase trio (DQ0 only)
    Off,
    Phase,
    Analog,
    Quad,
    Hall,
}

/// The optional fourth probe of a double pulse.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DptFourth {
    Off,
    Gate,
    DiodeV,
    DiodeI,
}

/// Which edge the double-pulse plot is zoomed to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DptZoom {
    Both,
    TurnOn,
    TurnOff,
}

impl super::Model {
    /// The line frequency of the power analysis, when one is set (0 lets the analysis find it in the signal).
    pub fn line_hz(&self) -> Option<f64> {
        (self.pw_fline > 0.0).then_some(self.pw_fline)
    }

    /// The switching frequency of the power analysis, when one is set (0 lets the analysis find it in the signal).
    pub fn switch_hz(&self) -> Option<f64> {
        (self.pw_fsw > 0.0).then_some(self.pw_fsw)
    }
}

/// Pane IDs retained in setup files (ui::tables::PANES).
pub const PANE_SPECTRUM: usize = 1;
pub const PANE_RESULTS: usize = 2;

impl super::Model {
    /// The full spectrum or either scope pane that computes spectral lines: raw records now and then are wanted
    /// (`deepmeas::want`); between them the last raw spectrum is held.
    pub fn spectrum_needs_raw(&self) -> bool {
        self.spec_src.ch().is_some_and(|c| self.ch[c].on)
            && (self.view == AView::Spectrum
                || self.view == AView::Scope && self.pane_visible && matches!(self.pane, PANE_SPECTRUM | PANE_RESULTS))
    }

    /// A spectrum shown live (the view or the spectrum pane): every record raw, live compression off. The Results
    /// pane reads its lines every 0.5 s and takes the raw records that come now and then (`spectrum_needs_raw`), so
    /// it keeps the compression and the waveform rate.
    pub fn spectrum_needs_every_raw(&self) -> bool {
        self.spectrum_needs_raw() && !(self.view == AView::Scope && self.pane == PANE_RESULTS)
    }
}
