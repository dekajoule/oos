// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The live analysers in the background (on the unit, `Ui::analysis_in_background`): one `analysis` thread measures
//! the newest record for the spectrum (`spectrum::measure`, the FFTs, and the optional distortion) or for the power
//! page (`power_rows`). One job is out at most; the newest record that comes meanwhile waits in one slot (a newer one
//! replaces it) and goes when the job is back. The live cadence keeps a budget (`next_start`). Without the thread
//! every path computes at once.
//!
//! A spectrum result is folded by the frame loop into the one trace state (`azr.spec_avg`, `spectrum::fold`). It
//! counts only while its epoch is current: the epoch moves with every change of the live key (source, settings) and
//! with a restart of the averaging, not with a computation in the frame loop; a change from outside it (SCPI) is seen
//! at the poll.
//!
//! The power rows keep no state between records. A result counts only while no other rows were written since its job
//! was made (`power_epoch`) and what it was made for (`PowerKey`: mode, sources, settings, capture) is unchanged. The
//! next record of a running acquisition is the same capture: a result is not dropped for being one record old.

use super::update::{power_rows, Input};
use super::*;
use crate::ui::worker::Worker;
use crate::wave::SampleKind;
use std::sync::Weak;

/// The fastest live cadence: one job a frame of the screen.
const MIN_INTERVAL_S: f64 = 1.0 / 30.0;
/// The share of one core the live analysis may take.
const DUTY: f64 = 0.5;

/// What a spectrum is computed for: a result of another key is not this spectrum.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::ui) struct Key {
    pub source: WaveId,
    pub input: SampleKind,
    pub dt: f64,
    pub settings: spectrum::Settings,
    pub pane: bool,
    pub distortion: bool,
}

/// The spectrum settings of the model a job was made under. A change that comes from outside the frame loop's own
/// path (SCPI, a remote page) is seen at the poll by this, before the frame loop's next `spec_key`.
type Model = (WaveId, f64, f64, f64, oos_dsp::math::Window, usize, usize, f32, bool, AView, usize);

/// One selected source of the power page: of a ref its samples and how many the page reads (none of a channel), the
/// time of the first one (deskew included) and their interval.
struct Source {
    /// held weakly: their memory is not given to other samples while the key lives, and a change in place moves them
    samples: Option<Weak<Vec<f32>>>,
    len: usize,
    t0: f64,
    dt: f64,
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        let same = match (&self.samples, &other.samples) {
            (Some(a), Some(b)) => Weak::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        same && (self.len, self.t0, self.dt) == (other.len, other.t0, other.dt)
    }
}

/// What power rows are computed for.
#[derive(PartialEq)]
struct PowerKey {
    mode: PowerMode,
    ids: (WaveId, WaveId, Option<WaveId>, Option<WaveId>),
    /// reference voltage, line and switching frequency
    values: (Option<f64>, Option<f64>, Option<f64>),
    sources: [Option<Source>; 4],
    channels: [Channel; NCH],
    /// the capture: the acquisition's stamp, whether there is a record at all, its place on the time axis, the history
    /// frame shown and the SIM generation
    capture: (u64, bool, usize, f32, Option<usize>, u64),
}

pub(in crate::ui) struct SpectrumJob {
    epoch: u64,
    model: Model,
    key: Key,
    v: Vec<f32>,
    f1: f64,
}

pub(in crate::ui) struct PowerJob {
    epoch: u64,
    key: PowerKey,
    input: Input,
}

pub(in crate::ui) enum Job {
    Spectrum(SpectrumJob),
    Power(Box<PowerJob>),
}

enum Output {
    Spectrum {
        epoch: u64,
        model: Model,
        key: Key,
        f1: f64,
        record: Option<spectrum::Periodogram>,
        dist: Option<spectrum::Distortion>,
    },
    Power {
        epoch: u64,
        key: PowerKey,
        rows: Vec<String>,
    },
}

pub(in crate::ui) struct Done {
    out: Output,
    /// seconds the thread took
    cost: f64,
}

#[derive(Default)]
pub(in crate::ui) struct Background {
    pub(in crate::ui) worker: Option<Worker<Job, Done>>,
    /// moves when a result out would be wrong (`Ui::spec_restart`, a key change)
    epoch: u64,
    key: Option<Key>,
    /// moves when a power result out would be older than the rows shown
    power_epoch: u64,
    /// what the rows shown, or the ones on the way, are for
    power_key: Option<PowerKey>,
    /// when the job out started (UI clock), and the earliest start of the next live one
    started: f64,
    next: f64,
    /// the update in hand is the live one of an acquisition step: it may go to the thread
    pub(in crate::ui) live: bool,
    /// the newest live record that came while a job was out or the budget waited: one slot, a newer one replaces
    /// it, `analysis_poll` hands it over once the thread is free and the budget has passed
    pending: Option<Job>,
}

/// The thread's side: the spectrum's record measured (the distortion when wanted), or the power rows.
fn run(plan: &mut spectrum::Plan, job: Job) -> Done {
    let t = std::time::Instant::now();
    let out = match job {
        Job::Spectrum(SpectrumJob { epoch, model, key, v, f1 }) => {
            let Key { dt, settings, distortion, .. } = key;
            let record = spectrum::measure(&v, dt, &settings, plan);
            let dist = if distortion { spectrum::distortion(&v, dt, None, 10) } else { None };
            Output::Spectrum { epoch, model, key, f1, record, dist }
        }
        Job::Power(job) => {
            let PowerJob { epoch, key, input } = *job;
            Output::Power { epoch, key, rows: power_rows(&input) }
        }
    };
    Done { out, cost: t.elapsed().as_secs_f64() }
}

/// The earliest start of the next live job after one that started at `started` and took `cost` seconds.
fn next_start(started: f64, cost: f64) -> f64 {
    started + MIN_INTERVAL_S.max(cost / DUTY)
}

impl Ui {
    /// The model's spectrum settings now (`Model`).
    fn spec_model(&self) -> Model {
        let m = &self.m;
        (
            m.spec_src,
            m.spec_center,
            m.spec_span,
            m.spec_rbw,
            m.spec_win,
            m.spec_harm,
            m.spec_trace,
            m.spec_ref,
            m.spec_dist,
            m.view,
            m.pane,
        )
    }

    /// From now on the live spectrum and power rows are measured in the background (the frame loop on the unit).
    pub fn analysis_in_background(&mut self) {
        let mut plan = spectrum::Plan::default();
        let mut placed = false;
        self.azr.bg.worker = Worker::spawn("analysis", move |job| {
            if !std::mem::replace(&mut placed, true) {
                crate::placement::to_little_cores();
            }
            run(&mut plan, job)
        })
        .ok();
    }

    /// `analyzer_update` for the record of an acquisition step: spectrum and power may go to the background.
    pub(in crate::ui) fn analyzer_update_live(&mut self) {
        self.azr.bg.live = true;
        self.analyzer_update();
        self.azr.bg.live = false;
    }

    /// The averaging starts again, and a result still out is no longer this spectrum. Nor is the distortion of the last
    /// one: until the next result the list shows dashes, not values of other settings or another source.
    pub(in crate::ui) fn spec_restart(&mut self) {
        self.azr.spec_avg = None;
        self.azr.dist = None;
        self.spec_none();
    }

    /// No spectrum this update (the source is off or has no samples): a result still out, or a record waiting, is no
    /// longer this spectrum.
    pub(super) fn spec_none(&mut self) {
        let bg = &mut self.azr.bg;
        bg.epoch += 1;
        if matches!(bg.pending, Some(Job::Spectrum(_))) {
            bg.pending = None;
        }
    }

    /// The key of the live spectrum about to be computed; a new one makes a result still out stale. A computation at
    /// once does not move it: one for another screen (an HDMI monitor's view) would drop every live result, and a
    /// change from outside the frame loop is seen at the poll (`Model`).
    pub(super) fn spec_key(&mut self, mut key: Key) {
        if !self.azr.bg.live {
            return;
        }
        // Auto RBW varies with the raw window's length; only the user's RBW setting restarts the trace.
        key.settings.rbw = self.m.spec_rbw;
        if self.azr.bg.key != Some(key) {
            self.spec_restart();
            self.azr.bg.key = Some(key);
        }
    }

    /// Hands the live spectrum's samples `v` to the thread when it may. None when it is taken care of there (sent now,
    /// or kept in the newest-record slot while one is out or the budget waits), else `v` back to compute here (no
    /// thread, not a live update).
    pub(super) fn spec_to_background(&mut self, key: Key, v: Vec<f32>, f1: f64) -> Option<Vec<f32>> {
        let model = self.spec_model();
        let bg = &mut self.azr.bg;
        if bg.worker.is_none() || !bg.live {
            return Some(v);
        }
        // the newest record waits in the slot; it goes now when the thread is free and the budget allows
        bg.pending = Some(Job::Spectrum(SpectrumJob { epoch: bg.epoch, model, key, v, f1 }));
        match self.submit_pending() {
            Some(Job::Spectrum(job)) => Some(job.v),
            _ => None,
        }
    }

    fn power_now(&self) -> PowerKey {
        let m = &self.m;
        let ids = (m.pw_v, m.pw_i, m.pw_vin, m.pw_clk);
        let source = |id: WaveId| match id {
            WaveId::Ref(i) => {
                let samples = self.refs.get(i).and_then(Option::as_ref).map(|r| std::sync::Arc::downgrade(&r.v));
                let (len, t0, dt) = self.reference_slice(i).map_or((0, 0.0, 0.0), |(v, t0, dt)| (v.len(), t0, dt));
                Source { samples, len, t0, dt }
            }
            WaveId::Ch(_) => Source { samples: None, len: 0, t0: self.source_time_origin(id, 0.0), dt: 0.0 },
        };
        PowerKey {
            mode: m.pw_mode,
            ids,
            values: (m.pw_ref, m.line_hz(), m.switch_hz()),
            sources: [Some(ids.0), Some(ids.1), ids.2, ids.3].map(|id| id.map(source)),
            channels: m.ch.clone(),
            capture: (
                m.hw_stamp,
                self.last[0].is_some(),
                m.tscale,
                m.delay,
                self.history.pos,
                self.replay.sim_revision,
            ),
        }
    }

    /// A power update begins. Rows of another key go at once: the page never shows them under the new title.
    pub(super) fn power_begin(&mut self) {
        let key = self.power_now();
        if self.azr.bg.power_key.as_ref() != Some(&key) {
            self.power_show(Vec::new());
            self.azr.bg.power_key = Some(key);
        }
    }

    /// The power rows from now on: a result still out, or a record waiting, is older and is dropped.
    pub(super) fn power_show(&mut self, rows: Vec<String>) {
        let bg = &mut self.azr.bg;
        bg.power_epoch += 1;
        if matches!(bg.pending, Some(Job::Power(_))) {
            bg.pending = None;
        }
        self.azr.power = rows;
    }

    /// Hands the live power inputs to the thread when there is one: None when it is taken care of there, else the
    /// inputs back to compute here (no thread, not a live update).
    pub(super) fn power_to_background(&mut self, input: Input) -> Option<Input> {
        if self.azr.bg.worker.is_none() || !self.azr.bg.live {
            return Some(input);
        }
        let key = self.power_now();
        let bg = &mut self.azr.bg;
        bg.pending = Some(Job::Power(Box::new(PowerJob { epoch: bg.power_epoch, key, input })));
        match self.submit_pending() {
            Some(Job::Power(job)) => Some(job.input),
            _ => None,
        }
    }

    /// Hands the waiting record to the thread when it is free and the budget has passed. The job back when the thread
    /// is gone, to compute here.
    fn submit_pending(&mut self) -> Option<Job> {
        let bg = &mut self.azr.bg;
        let worker = bg.worker.as_mut()?;
        if worker.busy() || self.now < bg.next {
            return None;
        }
        let (epoch, power_epoch) = (bg.epoch, bg.power_epoch);
        let job = bg.pending.take().filter(|job| match job {
            Job::Spectrum(job) => job.epoch == epoch,
            Job::Power(job) => job.epoch == power_epoch,
        })?;
        match worker.submit(job) {
            Ok(()) => {
                bg.started = self.now;
                None
            }
            Err(std::sync::mpsc::TrySendError::Full(job) | std::sync::mpsc::TrySendError::Disconnected(job)) => {
                // the thread is gone: compute here again
                bg.worker = None;
                Some(job)
            }
        }
    }

    /// Every step: takes a finished result and shows it when it is still current; the rows of the peak list follow
    /// the clock also without one.
    pub(in crate::ui) fn analysis_poll(&mut self) {
        self.azr.peak_rows.tick(self.now, self.m.spec_sort != 0);
        match self.azr.bg.worker.as_mut().map(Worker::poll) {
            Some(Ok(done)) => self.analysis_take(done),
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                // the thread is gone: discard its pending work, and compute here on the next update
                let bg = &mut self.azr.bg;
                (bg.worker, bg.pending) = (None, None);
                bg.epoch += 1;
                bg.power_epoch += 1;
            }
            _ => {}
        }
        // the record that waited (the last one before a Stop, or the newest while a job was out)
        match self.submit_pending() {
            // the thread is gone: the next update computes here
            Some(Job::Spectrum(_)) => self.azr.bg.epoch += 1,
            Some(Job::Power(job)) => self.power_take(job.epoch, &job.key, power_rows(&job.input)),
            None => {}
        }
    }

    /// A finished job: shown when it is still current.
    fn analysis_take(&mut self, done: Done) {
        self.azr.bg.next = next_start(self.azr.bg.started, done.cost);
        match done.out {
            Output::Spectrum { epoch, model, key, f1, record, dist } => {
                self.spec_take(epoch, model, key, f1, record, dist)
            }
            Output::Power { epoch, key, rows } => self.power_take(epoch, &key, rows),
        }
    }

    fn power_take(&mut self, epoch: u64, key: &PowerKey, rows: Vec<String>) {
        if epoch != self.azr.bg.power_epoch {
            return;
        }
        // changed from outside (SCPI, a remote page) with no update since: the rows shown are of the old key too
        self.azr.power = if *key == self.power_now() { rows } else { Vec::new() };
    }

    fn spec_take(
        &mut self,
        epoch: u64,
        model: Model,
        key: Key,
        f1: f64,
        record: Option<spectrum::Periodogram>,
        dist: Option<spectrum::Distortion>,
    ) {
        let current = self.spec_model();
        let bg = &mut self.azr.bg;
        if model != current {
            // changed from outside (SCPI, a remote page): the frame loop has not met the new key yet
            bg.epoch += 1;
        }
        if epoch != bg.epoch {
            return;
        }
        let sp = match record {
            Some(record) => spectrum::fold(record, &key.settings, &mut self.azr.spec_avg),
            None => {
                // too short for a spectrum: shown empty, as the frame loop shows it (`spectrum::analyze`)
                self.azr.spec_avg = None;
                spectrum::Spectrum { ref_level_dbv: key.settings.ref_level_dbv, ..Default::default() }
            }
        };
        self.spec_show(sp, dist, f1, key.pane);
    }
}

#[cfg(test)]
#[path = "background_tests.rs"]
mod tests;
