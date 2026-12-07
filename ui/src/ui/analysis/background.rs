// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The live spectrum in the background (on the unit, `Ui::analysis_in_background`): one `analysis` thread measures the
//! newest record (`spectrum::measure`, the FFTs) and the optional distortion; the frame loop folds the result into the
//! one trace state (`azr.spec_avg`, `spectrum::fold`) and shows it. One job is out at most; the newest record that
//! comes meanwhile waits in one slot (a newer one replaces it) and goes when the job is back. A result counts only
//! while its epoch is current: the epoch moves with every change of the live key (source, settings) and with a
//! restart of the averaging, not with a computation in the frame loop; a change from outside it (SCPI) is seen at
//! the poll. The live cadence keeps a budget (`next_start`). Without the thread every path computes at once.

use super::*;
use crate::ui::worker::Worker;
use crate::wave::SampleKind;

/// The fastest live cadence: one spectrum a frame of the screen.
const MIN_INTERVAL_S: f64 = 1.0 / 30.0;
/// The share of one core the live spectrum may take.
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

pub(in crate::ui) struct Job {
    epoch: u64,
    model: Model,
    key: Key,
    v: Vec<f32>,
    f1: f64,
}

pub(in crate::ui) struct Done {
    epoch: u64,
    model: Model,
    key: Key,
    f1: f64,
    record: Option<spectrum::Periodogram>,
    dist: Option<spectrum::Distortion>,
    /// seconds the thread took
    cost: f64,
}

#[derive(Default)]
pub(in crate::ui) struct Background {
    pub(in crate::ui) worker: Option<Worker<Job, Done>>,
    /// moves when a result out would be wrong (`Ui::spec_restart`, a key change)
    epoch: u64,
    key: Option<Key>,
    /// when the job out started (UI clock), and the earliest start of the next live one
    started: f64,
    next: f64,
    /// the update in hand is the live one of an acquisition step: it may go to the thread
    pub(in crate::ui) live: bool,
    /// the newest live record that came while a job was out or the budget waited: one slot, a newer one replaces
    /// it, `analysis_poll` hands it over once the thread is free and the budget has passed
    pending: Option<Job>,
}

/// The thread's side: the record measured, the distortion when wanted.
fn run(plan: &mut spectrum::Plan, job: Job) -> Done {
    let t = std::time::Instant::now();
    let Key { dt, settings, distortion, .. } = job.key;
    let record = spectrum::measure(&job.v, dt, &settings, plan);
    let dist = if distortion { spectrum::distortion(&job.v, dt, None, 10) } else { None };
    Done { epoch: job.epoch, model: job.model, key: job.key, f1: job.f1, record, dist, cost: t.elapsed().as_secs_f64() }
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

    /// From now on the live spectrum is measured in the background (the frame loop on the unit).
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

    /// `analyzer_update` for the record of an acquisition step: the spectrum may go to the background.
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
        bg.pending = None;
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
        bg.pending = Some(Job { epoch: bg.epoch, model, key, v, f1 });
        self.spec_submit_pending()
    }

    /// Hands the waiting record to the thread when it is free and the budget has passed. Its samples back when the
    /// thread is gone, to compute here.
    fn spec_submit_pending(&mut self) -> Option<Vec<f32>> {
        let bg = &mut self.azr.bg;
        let worker = bg.worker.as_mut()?;
        if worker.busy() || self.now < bg.next {
            return None;
        }
        let job = bg.pending.take().filter(|job| job.epoch == bg.epoch)?;
        match worker.submit(job) {
            Ok(()) => {
                bg.started = self.now;
                None
            }
            Err(std::sync::mpsc::TrySendError::Full(job) | std::sync::mpsc::TrySendError::Disconnected(job)) => {
                // the thread is gone: compute here again
                bg.worker = None;
                Some(job.v)
            }
        }
    }

    /// Every step: takes a finished spectrum and shows it when it is still current; the rows of the peak list follow
    /// the clock also without one.
    pub(in crate::ui) fn analysis_poll(&mut self) {
        self.azr.peak_rows.tick(self.now, self.m.spec_sort != 0);
        match self.azr.bg.worker.as_mut().map(Worker::poll) {
            Some(Ok(done)) => self.spec_take(done),
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                // the thread is gone: discard its pending work, and compute here on the next update
                self.azr.bg.worker = None;
                self.spec_none();
            }
            _ => {}
        }
        // the record that waited (the last one before a Stop, or the newest while a job was out)
        if self.spec_submit_pending().is_some() {
            // the thread is gone: the next update computes here
            self.azr.bg.epoch += 1;
        }
    }

    /// A finished job: shown when it is still current.
    fn spec_take(&mut self, done: Done) {
        let current = self.spec_model();
        let bg = &mut self.azr.bg;
        bg.next = next_start(bg.started, done.cost);
        if done.model != current {
            // changed from outside (SCPI, a remote page): the frame loop has not met the new key yet
            bg.epoch += 1;
        }
        if done.epoch != bg.epoch {
            return;
        }
        let sp = match done.record {
            Some(record) => spectrum::fold(record, &done.key.settings, &mut self.azr.spec_avg),
            None => {
                // too short for a spectrum: shown empty, as the frame loop shows it (`spectrum::analyze`)
                self.azr.spec_avg = None;
                spectrum::Spectrum { ref_level_dbv: done.key.settings.ref_level_dbv, ..Default::default() }
            }
        };
        self.spec_show(sp, done.dist, done.f1, done.key.pane);
    }
}

#[cfg(test)]
#[path = "background_tests.rs"]
mod tests;
