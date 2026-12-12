// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The analysers in the plot area: spectrum analyser (RBW, trace modes, peak markers, waterfall,
//! THD/SNR/SFDR), eye diagram with jitter (eyepage.rs), power analysis, and Identify (names the signals and applies a
//! trigger and decoder). The maths is in oos-dsp (`spectrum`, `eye`, `power`, `identify`); this module holds the menus
//! (`analysis/menu.rs`), the per-record update on every captured sample (`Ui::meas_wave`, `analysis/update.rs`), the
//! drawing (`analysis/draw.rs`) and the measurements of channels and references (`analysis/measure.rs`); this file
//! keeps the state they share.

use super::magnetic::missing_wave;
use super::worker::Worker;
use super::*;
use oos_dsp::{eye, identify, power, spectrum};
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

mod background;
mod draw;
mod measure;
#[cfg(test)]
mod measurement_gate_tests;
mod menu;
mod peaks;
#[cfg(test)]
mod spectrum_input_tests;
mod update;

pub(in crate::ui) use draw::{PowerPage, SpectrumPage};
use measure::*;
pub(in crate::ui) use measure::{analyze_samples, Measured, RefMeasureKey, Sources};

#[cfg(test)]
#[path = "channel_measurement_tests.rs"]
mod channel_measurement_tests;
#[path = "measure_own.rs"]
mod own;

/// Which display requests analysis. Only the panel owns the lifetime of its peak rows.
pub(super) enum AnalyzerView {
    Panel,
    Monitor,
}

/// Analyser state kept between records.
#[derive(Default)]
pub struct State {
    pub(super) catalog_measurements: RefCell<super::meascatalog::backend::State>,
    /// The shared worker survives replay resets and additive imports.
    pub(super) reference_search: RefCell<super::reference_search::Cache>,
    pub(super) reference_decode: RefCell<super::reference_decode::Cache>,
    pub(super) measure_pairs: RefCell<super::measure_pairs::State>,
    /// Shared analyses avoid rescanning or copying a long record for each readout.
    ref_measure: [RefCell<Option<RefMeasureCache>>; NREF],
    ref_measure_pending: [Cell<Option<RefMeasureKey>>; NREF],
    ch_measure: [RefCell<Option<RefMeasureCache>>; NCH],
    ch_measure_pending: [Cell<Option<RefMeasureKey>>; NCH],
    /// the channel whose waiting large record the worker takes first (`Ui::channel_has_turn`)
    ch_measure_turn: Cell<usize>,
    ref_measure_worker: RefCell<Option<RefMeasureWorker>>,
    own_measure: RefCell<own::State>,
    measure_view: Option<(u32, u32, bool)>,
    pub spec: Option<spectrum::Spectrum>,
    pub spec_reason: Option<&'static str>,
    pub spec_avg: Option<spectrum::Avg>,
    /// the live spectrum's thread, epoch and budget
    pub(super) bg: background::Background,
    pub wf: Option<spectrum::Waterfall>,
    pub dist: Option<spectrum::Distortion>,
    /// the lines of the last update, in the order of the table
    pub peaks: Vec<spectrum::Marker>,
    /// the rows of the table and the markers, kept from update to update (`peaks.rs`)
    pub(super) peak_rows: peaks::Tracker,
    /// top of the band the pane follows (0 = none yet), and when the Results pane last had a spectrum
    pub spec_stop: f64,
    pub spec_t: f64,
    /// the limit line, and of the traces since it was set: how many, how many went over, the worst bin
    pub limit: Option<spectrum::Limit>,
    pub limit_n: u64,
    pub limit_over: u64,
    pub limit_worst: Option<(f64, f32)>,
    pub eye: Option<eye::Eye>,
    pub(super) eye_auto: super::eyepage::automatic::State,
    /// what the eye was built for (source, clock, scale, offset, rate, raster size)
    pub eye_key: (u8, usize, u8, usize, u32, u32, u64, i32, i32),
    /// the ref record already folded in, so a second pass does not count it again
    pub eye_ref: Option<(usize, u64)>,
    pub eye_sim_revision: Option<(usize, u64)>,
    pub eye_res: Option<(eye::EyeMeas, eye::Jitter, f64)>,
    pub page: super::eyepage::Page,
    pub power: Vec<String>,
    pub mag: Option<oos_dsp::magnetic::Magnetic>,
    pub mag_note: String,
    pub dq: Option<oos_dsp::motor::Dq0>,
    pub mech: Option<oos_dsp::motor::Mech>,
    pub inv_note: String,
    pub dpt: Option<oos_dsp::dpt::Pulse>,
    /// E on / E off from `power::switching`, printed beside the double-pulse figures
    pub dpt_loss: Option<(f64, f64)>,
    pub dpt_note: String,
    /// min/max of Vds, Id, Vgs inside the zoom window
    pub dpt_t: (f64, f64),
    pub dpt_v: Vec<(f32, f32)>,
    pub dpt_i: Vec<(f32, f32)>,
    pub dpt_g: Vec<(f32, f32)>,
    pub findings: Vec<identify::Finding>,
    /// protocol watch: on/off, the bus last named per channel group, time of the last check
    pub watch: bool,
    pub watch_seen: Vec<String>,
    pub watch_t: f64,
    /// bandwidth test (bwtest.rs): result, info line, time of the last update, the fold in the background
    pub bw: Option<oos_dsp::bandwidth::StepResponse>,
    pub bw_info: String,
    /// The last raw record the step took while a pair record of the live compression or of deep memory is held
    /// (`compress::hold`, `deepmeas::hold`): what `:BANDwidth:ITEM?` folds for a channel then (`bw_channel_record`)
    pub bw_raw: Option<Record>,
    /// The record shown at the last step was a held pair record: a raw record shown after it is kept as `bw_raw` (the
    /// live compression's raw records are shown, between its pair records)
    pub bw_pairs_held: bool,
    pub bw_t: f64,
    pub bw_bg: super::bwtest::Background,
}

#[cfg(test)]
#[path = "analysis_monitor_tests.rs"]
mod analysis_monitor_tests;
