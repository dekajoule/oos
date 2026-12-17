// SPDX-License-Identifier: GPL-2.0-or-later

//! Selected-source Eye setup and bounded immutable-reference analysis.
use super::*;
use crate::ui::worker::Worker;
use oos_dsp::eye::{infer, Summary};

const BACKGROUND_POINTS: usize = 262_144;
const PROBE_POINTS: usize = 131_072;
// Analysis resolution is independent of the pane's pixels. Every native sample
// still contributes; blit_hits scales this fixed density image for any placement.
const DENSITY_WIDTH: usize = 256;
const DENSITY_HEIGHT: usize = 192;
const CURVE_COLUMNS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Key(Vec<u64>);

#[derive(Clone, Debug, PartialEq, Eq)]
struct CaptureTag {
    source: WaveId,
    revision: u64,
}

fn capture_label(captures: &[CaptureTag]) -> String {
    captures
        .iter()
        .map(|capture| {
            format!(
                "{}{} #{}",
                match capture.source {
                    WaveId::Ch(_) => "CH",
                    WaveId::Ref(_) => "R",
                },
                match capture.source {
                    WaveId::Ch(c) => c + 1,
                    WaveId::Ref(i) => i + 1,
                },
                capture.revision
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

struct Job {
    key: Key,
    context: Key,
    captures: Vec<CaptureTag>,
    source_name: String,
    data: EyeWave<EyeSamples<'static>>,
    clock: Option<EyeWave<EyeSamples<'static>>>,
    rail: Option<EyeWave<EyeSamples<'static>>>,
    requested_rate: Option<f64>,
    settings: FactSettings,
}

struct Computed {
    summary: Summary,
    eye: eye::Eye,
    page: Page,
    meas: eye::EyeMeas,
    jitter: Jitter,
    period: f64,
}

struct Finished {
    key: Key,
    context: Key,
    captures: Vec<CaptureTag>,
    result: Result<Computed, String>,
}

impl Job {
    fn finish(self) -> Finished {
        let key = self.key.clone();
        let context = self.context.clone();
        let captures = self.captures.clone();
        Finished { key, context, captures, result: compute(self) }
    }
}

#[derive(Default)]
pub(in crate::ui) struct State {
    pub enabled: bool,
    pub summary: Option<Summary>,
    // The single worker slot stays busy until polled, even after its job is invalidated.
    pending_valid: bool,
    applied: Option<Key>,
    applied_context: Option<Key>,
    completed_captures: Vec<CaptureTag>,
    updating: bool,
    failed: bool,
    worker: Option<Worker<Job, Finished>>,
    pub submitted: usize,
    pub applied_results: usize,
}

impl State {
    pub fn invalidate(&mut self) {
        self.pending_valid = false;
        self.applied = None;
        self.applied_context = None;
        self.completed_captures.clear();
        self.updating = false;
        self.summary = None;
        self.failed = false;
    }

    /// A required input is missing: work in flight is discarded, the displayed result stays.
    pub(super) fn input_gap(&mut self) {
        self.pending_valid = false;
        self.updating = false;
    }

    pub(in crate::ui) fn snapshot_caption(&self) -> Option<String> {
        (!self.completed_captures.is_empty()).then(|| {
            format!("{}{}", capture_label(&self.completed_captures), if self.updating { " updating" } else { "" })
        })
    }
}

pub(super) fn probe_rate(v: &[f32], dt: f64) -> Option<f64> {
    let count = v.len().min(PROBE_POINTS);
    if count < 8 {
        return None;
    }
    let mut rates = Vec::new();
    for start in [0, v.len().saturating_sub(count) / 2, v.len().saturating_sub(count)] {
        if let Ok((summary, _)) = infer(&v[start..start + count], dt, None, false) {
            rates.push(summary.rate);
        }
        if v.len() <= count {
            break;
        }
    }
    rates.sort_by(f64::total_cmp);
    rates.get(rates.len() / 2).copied()
}

fn show_quality(page: &mut Page, summary: &Summary) {
    page.status[0] = format!(
        "{}: {} threshold, {:.1} samples/UI{}",
        summary.recovery,
        si_short(summary.threshold as f64, "V"),
        summary.samples_per_ui,
        if summary.warning.is_empty() { "" } else { " (limited)" }
    );
    // Preserve the second line's measured/model/upper-limit state.
    if !summary.warning.is_empty() {
        page.stats.push(cell("Quality", summary.warning.replace("samples/UI", "sa/UI"), Kind::Missing));
    }
}

fn compute(job: Job) -> Result<Computed, String> {
    #[cfg(test)]
    let profile_start = std::time::Instant::now();
    macro_rules! checkpoint {
        ($stage:expr) => {{
            #[cfg(test)]
            if std::env::var_os("OOS_EYE_PROFILE").is_some() {
                eprintln!("Auto Eye profile {} cumulative={:?}", $stage, profile_start.elapsed());
            }
        }};
    }
    checkpoint!(format!("start points={} raster={}x{}", job.data.v.as_ref().len(), DENSITY_WIDTH, DENSITY_HEIGHT));
    let (dt, t0, n) = if let Some(clock) = &job.clock {
        eye_common_grid(&job.data, clock).ok_or("Eye data and clock have no overlapping sample interval")?
    } else {
        (job.data.dt, job.data.t0, job.data.v.as_ref().len())
    };
    let data = eye_on_grid(job.data.view(), t0, dt, n);
    let clock_wave = job.clock.as_ref().map(|clock| eye_on_grid(clock.view(), t0, dt, n));
    let rail_wave = job.rail.as_ref().map(|rail| eye_on_grid(rail.view(), t0, dt, n));
    checkpoint!("aligned");
    let recovery_wave = clock_wave.as_deref().unwrap_or(&data);
    let (summary, clock) = infer(recovery_wave, dt, job.requested_rate, clock_wave.is_some())?;
    checkpoint!(format!("clock rate={} edges={}", summary.rate, clock.edges.len()));
    let st = stats(&data, dt);
    checkpoint!("data statistics");
    let (lo, hi, step) = eye_range(st.vmin as f64, st.vmax as f64);
    let mut eye = eye::Eye::new(DENSITY_WIDTH, DENSITY_HEIGHT, 2, lo as f32, hi as f32);
    let gated;
    let accumulated = if clock_wave.is_some() {
        gated = eye::gate_around_clock(&data, dt, &clock, 1.5);
        &gated[..]
    } else {
        &data[..]
    };
    let fold = if clock_wave.is_some() {
        let height = |candidate: &eye::Clock| {
            let mut preview = eye::Eye::new(48, 48, 2, lo as f32, hi as f32);
            preview.accumulate(accumulated, dt, candidate);
            let h = preview.measure(candidate.period).height;
            if h.is_finite() {
                h
            } else {
                f64::NEG_INFINITY
            }
        };
        let shifted = eye::center_strobe(&clock);
        if height(&shifted) > height(&clock) {
            shifted
        } else {
            clock.clone()
        }
    } else {
        clock.clone()
    };
    checkpoint!("fold prepared");
    eye.accumulate(accumulated, dt, &fold);
    checkpoint!("raster accumulated");
    let meas = eye.measure(clock.period);
    checkpoint!("eye measured");
    let tie = eye::tie(&clock.edges, &clock);
    let mut page = Page { vstep: step, ..Page::default() };
    page.add(&tie, &clock);
    page.paint(&eye);
    page.levels = (meas.one.is_finite() && meas.zero.is_finite()).then_some((meas.one, meas.zero));
    let mut sorted = page.pool.clone();
    sorted.sort_by(f64::total_cmp);
    let mut jitter = eye::jitter(&sorted);
    let rms = |(sum, count): (f64, u64)| if count == 0 { f64::NAN } else { (sum / count as f64).sqrt() };
    jitter.period_jitter_rms = rms(page.step);
    jitter.c2c_rms = rms(page.step2);
    let trend = eye::tie_trend(&clock.edges, &tie, &clock);
    page.chart_trend(&trend, &clock, CURVE_COLUMNS);
    page.chart_hist(&jitter);
    let (pj, why) = page.chart_spec(&trend, &clock, CURVE_COLUMNS);
    page.chart_tub(&sorted, &jitter, clock.period, CURVE_COLUMNS);
    page.text_jitter(&jitter, pj, &why);
    page.text_eye(&eye, &meas, clock.period, dt);
    page.text_status(&jitter);
    checkpoint!("TIE and charts");
    let scope = if job.captures.is_empty() {
        "fixed full record".into()
    } else {
        format!("snapshot {}", capture_label(&job.captures))
    };
    page.title = format!("{} - {} - {} - {}", job.source_name, scope, si_short(summary.rate, "b/s"), summary.recovery);
    let means = page.means.clone();
    let (measured, model, eye_model) = populate_eye_facts(
        &mut page,
        job.settings,
        FactInput { clk: &clock, tie: &tie, trend: &trend, j: &jitter, meas: &meas, wave: &data, dt, means: &means },
        rail_wave.as_ref().map(|wave| (wave.as_ref(), dt)),
        clock_wave.as_ref().map(|wave| (data.as_ref(), wave.as_ref(), dt)),
    );
    page.measured.extend(measured);
    page.model.extend(model);
    page.eye_model.extend(eye_model);
    show_quality(&mut page, &summary);
    checkpoint!("facts complete");
    Ok(Computed { summary, eye, page, meas, jitter, period: clock.period })
}

impl Ui {
    fn auto_eye_inputs(&self) -> impl Iterator<Item = WaveId> {
        [Some(self.m.eye_src), self.m.eye_b, self.m.eye_rail].into_iter().flatten()
    }

    fn auto_eye_identity(&self, id: WaveId, out: &mut Vec<u64>, snapshot: bool) -> bool {
        match id {
            WaveId::Ref(i) => {
                let Some(r) = self.eye_reference(i) else { return false };
                let sim = self.session_is_sim && i == self.m.sim_slot;
                out.extend([
                    1,
                    i as u64,
                    r.v.len() as u64,
                    r.dt.to_bits(),
                    self.source_time_origin(id, r.t0).to_bits(),
                    sim as u64,
                ]);
                if snapshot || !sim {
                    out.push(r.v.as_ptr() as u64);
                    let stride = (r.v.len() / 64).max(1);
                    out.extend(r.v.iter().step_by(stride).map(|value| value.to_bits() as u64));
                }
                if sim {
                    if snapshot {
                        out.push(self.replay.sim_revision);
                    } else {
                        out.extend([
                            self.m.sim_preset as u64,
                            self.m.sim_rate.to_bits(),
                            self.m.sim_prbs as u64,
                            self.m.sim_vhigh.to_bits(),
                            self.m.sim_vlow.to_bits(),
                            self.m.sim_rise.to_bits(),
                            self.m.sim_noise.to_bits(),
                            self.m.sim_bw.to_bits(),
                            self.m.sim_deemph.to_bits(),
                            self.m.sim_ssc as u64,
                            self.m.sim_ssc_center as u64,
                            self.m.sim_ssc_deviation.to_bits(),
                            self.m.sim_ssc_hz.to_bits(),
                            self.m.sim_rj.to_bits(),
                            self.m.sim_pj.to_bits(),
                            self.m.sim_pjhz.to_bits(),
                            self.m.sim_dcd_pp.to_bits(),
                            self.m.sim_corr_rj.to_bits(),
                            self.m.sim_corr_hz.to_bits(),
                        ]);
                    }
                }
            }
            WaveId::Ch(c) => {
                let Some(rec) = self.last[0].as_ref() else { return false };
                let Some((values, dt, _)) = self.eye_channel_samples(rec, c) else { return false };
                out.extend([0, c as u64, values.len() as u64, dt.to_bits(), self.source_time_shift(id).to_bits()]);
                if snapshot {
                    out.extend([self.counts.records, self.counts.wfm_total, values.as_ptr() as u64]);
                    if let Some(raw) = &rec.raw {
                        out.extend([raw.frame.seq, std::sync::Arc::as_ptr(&raw.frame) as u64]);
                    } else {
                        out.push(rec.t0.to_bits());
                    }
                } else {
                    let ch = &self.m.ch[c];
                    out.extend([
                        ch.coupling as u64,
                        ch.bw as u64,
                        ch.invert as u64,
                        ch.bias.to_bits() as u64,
                        ch.probe.to_bits() as u64,
                        ch.volts_per_div().to_bits() as u64,
                        ch.offset.to_bits() as u64,
                        self.m.mdepth as u64,
                        self.m.acq as u64,
                    ]);
                    out.push(rec.raw.as_ref().map_or(0, |raw| 1 + raw.conditioned as u64));
                }
            }
        }
        true
    }

    fn auto_eye_key(&self) -> Option<Key> {
        self.auto_eye_key_for(true)
    }

    fn auto_eye_context_key(&self) -> Option<Key> {
        self.auto_eye_key_for(false)
    }

    /// The identity of the Eye inputs. A completion publishes only if the context key at completion equals the key at
    /// submit, and only while the other gates hold: the job is still valid (no input gap or invalidation since submit),
    /// the page is open, and automatic analysis is on or the record is large. The key covers every input of the
    /// computation and nothing that is only a gate: channel visibility gates the analysis but is not an input, so a
    /// channel turned off and on again between two polls keeps the key, and the job, valid. A gap the poll sees while
    /// the channel is off rejects the job instead.
    fn auto_eye_key_for(&self, snapshot: bool) -> Option<Key> {
        let mut key = vec![
            self.waveform_epoch(),
            self.m.eye_from_record as u64,
            if self.m.eye_from_record { 0 } else { self.m.eye_rate.to_bits() },
        ];
        if !self.auto_eye_identity(self.m.eye_src, &mut key, snapshot) {
            return None;
        }
        // A selected rail is optional for timing but part of the automatic/background analysis identity.
        for companion in [self.m.eye_b, self.m.eye_rail] {
            key.push(companion.is_some() as u64);
            if let Some(id) = companion {
                if !self.auto_eye_identity(id, &mut key, snapshot) {
                    return None;
                }
            }
        }
        key.extend([
            self.m.eye_ber.to_bits(),
            self.m.eye_pn_lo.to_bits(),
            self.m.eye_pn_hi.to_bits(),
            self.m.eye_notch.to_bits(),
            self.m.eye_npj as u64,
            self.m.eye_hp as u64,
        ]);
        // Placement, drawer animation, plot expansion and trace zoom are display
        // transforms; they cannot invalidate full-record waveform analysis.
        Some(Key(key))
    }

    pub(super) fn auto_eye_large(&self) -> bool {
        self.eye_large_record(self.last[0].as_ref())
    }

    pub(super) fn eye_large_record(&self, rec: Option<&Record>) -> bool {
        self.auto_eye_inputs().any(|id| match id {
            WaveId::Ref(i) => self.refs.get(i).and_then(Option::as_ref).is_some_and(|r| r.v.len() > BACKGROUND_POINTS),
            WaveId::Ch(c) => rec
                .and_then(|rec| self.eye_retained_channel_samples(rec, c))
                .is_some_and(|(values, _, _)| values.len() > BACKGROUND_POINTS),
        })
    }

    fn auto_eye_captures(&self) -> Vec<CaptureTag> {
        let mut tags = Vec::new();
        for source in self.auto_eye_inputs() {
            let revision = match source {
                WaveId::Ref(i) if self.session_is_sim && i == self.m.sim_slot => Some(self.replay.sim_revision),
                WaveId::Ch(_) => Some(self.counts.records),
                _ => None,
            };
            if let Some(revision) = revision {
                if !tags.iter().any(|tag: &CaptureTag| tag.source == source) {
                    tags.push(CaptureTag { source, revision });
                }
            }
        }
        tags
    }

    fn auto_eye_failure(&mut self, message: String) {
        self.azr.eye = None;
        self.azr.eye_res = None;
        self.azr.eye_auto.summary = None;
        self.azr.eye_auto.failed = true;
        self.azr.page = Page::default();
        self.azr.page.status = [format!("Auto Eye: {}", self.wave_name(self.m.eye_src)), message];
    }

    fn auto_eye_waiting(&mut self, context: &Key, captures: &[CaptureTag]) {
        self.azr.eye_auto.updating = true;
        if self.azr.eye_auto.applied_context.as_ref() == Some(context) && self.azr.eye_res.is_some() {
            return;
        }
        self.azr.eye = None;
        self.azr.eye_res = None;
        self.azr.eye_auto.summary = None;
        self.azr.eye_auto.completed_captures.clear();
        self.azr.page = Page::default();
        let scope = if captures.is_empty() {
            "full stored record".into()
        } else {
            format!("capture snapshot {}", capture_label(captures))
        };
        self.azr.page.status =
            ["Computing Eye/Jitter".into(), format!("{} - {}", self.wave_name(self.m.eye_src), scope)];
    }

    pub(in crate::ui) fn eye_auto_poll(&mut self) {
        // STOP delivers no record: a channel gap is seen here, also while the page is not shown.
        if self.azr.eye_auto.pending_valid && self.eye_current_missing().is_some() {
            self.azr.eye_auto.input_gap();
        }
        self.eye_auto_complete();
    }

    fn eye_auto_complete(&mut self) {
        let finished = self.azr.eye_auto.worker.as_mut().and_then(|worker| worker.poll().ok());
        let Some(finished) = finished else { return };
        let pending_valid = std::mem::take(&mut self.azr.eye_auto.pending_valid);
        if !self.eye_open() || (!self.azr.eye_auto.enabled && !self.auto_eye_large()) {
            return;
        }
        if !pending_valid || self.auto_eye_context_key().as_ref() != Some(&finished.context) {
            #[cfg(test)]
            if std::env::var_os("OOS_EYE_PROFILE").is_some() {
                eprintln!(
                    "Auto Eye profile stale completion submitted={} applied={} page={:?}",
                    self.azr.eye_auto.submitted,
                    self.azr.eye_auto.applied_results,
                    self.eye_page_rect()
                );
            }
            // Keep only metadata while old work finishes, then submit the latest
            // source/settings without requiring another click or acquisition.
            // Do not let the generic analyser update switch away from a missing channel.
            if self.eye_current_missing().is_none() {
                self.analyzer_update();
            }
            return;
        }
        let newer_capture = self.auto_eye_key().as_ref() != Some(&finished.key);
        self.azr.eye_auto.applied = Some(finished.key);
        self.azr.eye_auto.applied_context = Some(finished.context);
        self.azr.eye_auto.completed_captures = finished.captures;
        self.azr.eye_auto.updating = newer_capture;
        match finished.result {
            Ok(result) => {
                if self.m.eye_from_record {
                    self.m.eye_rate = result.summary.rate;
                }
                self.azr.eye_auto.summary = Some(result.summary);
                self.azr.eye_auto.failed = false;
                self.azr.eye_auto.applied_results += 1;
                self.azr.eye = Some(result.eye);
                self.azr.page = result.page;
                self.azr.eye_res = Some((result.meas, result.jitter, result.period));
            }
            Err(message) => self.auto_eye_failure(message),
        }
        if newer_capture {
            self.analyzer_update();
        }
    }

    /// Returns true when the async path or an explicit failure owns this update.
    pub(in crate::ui) fn eye_auto_update(&mut self, rec: &Record) -> bool {
        let large = self.eye_large_record(Some(rec));
        if !self.azr.eye_auto.enabled && !large {
            return false;
        }
        self.eye_auto_complete();
        let Some(key) = self.auto_eye_key() else {
            self.auto_eye_failure("No samples on the selected source; choose a loaded or active source".into());
            return true;
        };
        let Some(context) = self.auto_eye_context_key() else {
            return true;
        };
        if self.azr.eye_auto.applied.as_ref() == Some(&key)
            && self.azr.eye_auto.applied_context.as_ref() == Some(&context)
        {
            self.azr.eye_auto.updating = false;
            // A stopped live record is one observation, however often menus,
            // panning or repainting request analysis of those same samples.
            return large || matches!(self.m.eye_src, WaveId::Ch(_)) || self.azr.eye_auto.failed;
        }
        // the rate set or found, unless it is of a faster record (`eye_rate_of_record`); a found rate is found again
        let requested = |ui: &mut Self, dt: f64| {
            let rate = ui.eye_rate_of_record(dt)?;
            Some(rate.filter(|_| !ui.m.eye_from_record))
        };
        if large {
            let captures = self.auto_eye_captures();
            let worker = self.azr.eye_auto.worker.get_or_insert_with(|| {
                Worker::spawn("reference-eye", Job::finish).expect("start reference Eye worker")
            });
            if worker.busy() {
                self.auto_eye_waiting(&context, &captures);
                return true;
            }
            let Some(data) = self.eye_snapshot(rec, self.m.eye_src) else { return true };
            let Some(requested) = requested(self, data.dt) else { return true };
            let clock = self.m.eye_b.and_then(|id| self.eye_snapshot(rec, id));
            let rail = self.m.eye_rail.and_then(|id| self.eye_snapshot(rec, id));
            let job = Job {
                key,
                context: context.clone(),
                captures: captures.clone(),
                source_name: self.wave_name(self.m.eye_src),
                data,
                clock,
                rail,
                requested_rate: requested,
                settings: FactSettings::from(&self.m),
            };
            if self.azr.eye_auto.worker.as_mut().is_some_and(|worker| worker.submit(job).is_ok()) {
                self.azr.eye_auto.pending_valid = true;
                self.azr.eye_auto.submitted += 1;
            }
            self.auto_eye_waiting(&context, &captures);
            return true;
        }
        let Some(wave) = self.eye_samples(rec, self.m.eye_b.unwrap_or(self.m.eye_src)) else { return true };
        let Some(requested) = requested(self, wave.dt) else { return true };
        match infer(wave.v.as_ref(), wave.dt, requested, self.m.eye_b.is_some()) {
            Ok((mut summary, _)) => {
                if self.m.eye_from_record {
                    // Noise changes the fitted mean slightly between captures;
                    // preserve its nominal UI so real fresh captures accumulate.
                    if self.m.eye_rate > 0.0 && (summary.rate / self.m.eye_rate - 1.0).abs() < 0.05 {
                        summary.rate = self.m.eye_rate;
                    }
                    self.m.eye_rate = summary.rate;
                }
                self.azr.eye_auto.summary = Some(summary);
                self.azr.eye_auto.failed = false;
                self.azr.eye_auto.applied = Some(key);
                self.azr.eye_auto.applied_context = Some(context);
                self.azr.eye_auto.completed_captures.clear();
                self.azr.eye_auto.updating = false;
                false
            }
            Err(message) => {
                self.azr.eye_auto.applied = Some(key);
                self.azr.eye_auto.applied_context = Some(context);
                self.azr.eye_auto.completed_captures.clear();
                self.azr.eye_auto.updating = false;
                self.auto_eye_failure(message);
                true
            }
        }
    }

    pub(in crate::ui) fn eye_auto_finish_status(&mut self) {
        if self.azr.eye_auto.enabled {
            if let Some(summary) = &self.azr.eye_auto.summary {
                show_quality(&mut self.azr.page, summary);
            }
        }
    }
}

#[cfg(test)]
mod performance_and_timing_tests {
    use super::*;
    use std::sync::mpsc;

    fn reference(values: Vec<f32>, dt: f64, t0: f64) -> RefWave {
        RefWave { label: "fixed analysis".into(), vpd: 0.5, ..RefWave::test(values, dt, t0) }
    }

    fn controlled(sim_slot: usize) -> (Ui, mpsc::Receiver<Job>, mpsc::SyncSender<Finished>) {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.set_offline(true);
        ui.session_is_sim = true;
        ui.m.sim_slot = sim_slot;
        ui.replay.sim_revision = 1;
        ui.refs[0] =
            Some(reference((0..300_000).map(|i| if i / 100 % 2 == 0 { -1.0 } else { 1.0 }).collect(), 1e-12, 0.0));
        ui.refs[1] = Some(reference(vec![-1.0, 1.0, -1.0, 1.0], 1e-12, 0.0));
        ui.m.meas.clear();
        ui.m.meas2.clear();
        ui.select_workspace_source(WaveId::Ref(0));
        ui.m.eye_src = WaveId::Ref(0);
        let (worker, requests, results) = Worker::manual();
        ui.azr.eye_auto.worker = Some(worker);
        (ui, requests, results)
    }

    #[test]
    fn missing_required_inputs_keep_the_result_in_each_analysis_path() {
        let (mut ui, requests, results) = controlled(1);
        ui.eye_make();
        results.send(requests.try_recv().unwrap().finish()).unwrap();
        ui.eye_auto_poll();
        let period = ui.azr.eye_res.as_ref().unwrap().2;
        let published_status = ui.azr.page.status.clone();
        assert!(ui.azr.page.missing.is_none());
        let blank = Ui::blank_record();

        for (background, automatic) in [(false, false), (false, true), (true, false)] {
            let source = if background { 0 } else { 1 };
            for (id, role) in [(WaveId::Ref(2), "source"), (WaveId::Ref(3), "clock")] {
                ui.azr.eye_auto.enabled = automatic;
                ui.m.eye_src = if role == "source" { id } else { WaveId::Ref(source) };
                ui.m.eye_b = Some(if role == "clock" { id } else { WaveId::Ref(source) });
                ui.eye_update(&blank);
                assert_eq!(ui.azr.page.missing, Some([missing_wave(id), format!("Switch the {role} on")]));
                assert_eq!(ui.azr.page.status, published_status);
                assert!(!ui.azr.page.readings.is_empty());
                assert!(ui.eye_readings().is_empty());
                assert!(ui.azr.eye.is_some());
                assert_eq!(ui.azr.eye_res.as_ref().unwrap().2, period);
                assert!(ui.azr.eye_auto.summary.is_some());
                assert!(requests.try_recv().is_err());
            }
        }
        ui.m.eye_src = WaveId::Ref(0);
        ui.m.eye_b = None;
        ui.eye_update(&blank);
        assert_eq!(ui.azr.page.status, published_status);
        assert!(ui.azr.page.missing.is_none());
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn stopped_eye_rail_availability_matches_analysis_path() {
        use crate::ui::testkit::q;

        for (automatic, large) in [(true, false), (false, true), (false, false)] {
            let (mut ui, requests, results) = controlled(1);
            let samples = ui.refs[0].as_ref().unwrap().v[..20_000].to_vec();
            ui.refs[0] = Some(reference(samples, 1e-12, 0.0));
            ui.m.run = RunState::Stop;
            ui.m.view = AView::Eye;
            ui.m.eye_rail = Some(WaveId::Ch(1));
            ui.m.ch[1].on = true;
            ui.m.eye_from_record = true;
            ui.azr.eye_auto.enabled = automatic;
            let mut rec = Ui::blank_record();
            rec.dt = 1e-12;
            rec.ch[1] = vec![1.0; if large { BACKGROUND_POINTS + 1 } else { 20_000 }];
            ui.last[0] = Some(rec.clone());
            ui.relayout();
            ui.eye_update(&rec);
            if large {
                results.send(requests.try_recv().unwrap().finish()).unwrap();
                ui.eye_auto_poll();
            }
            let mut scpi = crate::scpi::Scpi::open(0);
            let cv = Canvas::new(PANEL_W, PANEL_H);
            let before = q(&mut scpi, &mut ui, &cv, ":EYE:ITEM? UI");
            assert_ne!(before, "9.9E37");
            let records = ui.azr.page.records;
            let status = ui.azr.page.status.clone();
            ui.m.ch[1].on = false;
            let required = automatic || large;
            assert_eq!(ui.eye_current_missing(), required.then_some((WaveId::Ch(1), "rail")));
            let expected = if required { "9.9E37" } else { &before };
            assert_eq!(q(&mut scpi, &mut ui, &cv, ":EYE:ITEM? UI"), expected);
            assert_eq!(ui.azr.page.records, records);
            assert_eq!(ui.azr.page.status, status);
            assert!(!ui.azr.page.readings.is_empty());
            assert!(ui.azr.eye.is_some());
            ui.m.ch[1].on = true;
            assert!(ui.eye_current_missing().is_none());
            assert_eq!(q(&mut scpi, &mut ui, &cv, ":EYE:ITEM? UI"), before);
        }
    }

    #[test]
    fn a_page_reset_during_an_input_gap_drops_the_notice_with_the_result() {
        let (mut ui, requests, results) = controlled(1);
        ui.eye_make();
        results.send(requests.try_recv().unwrap().finish()).unwrap();
        ui.eye_auto_poll();
        let blank = Ui::blank_record();
        ui.m.eye_b = Some(WaveId::Ref(3));
        ui.eye_update(&blank);
        assert!(ui.azr.page.missing.is_some());
        ui.azr.page = Page::default();
        ui.m.eye_b = None;
        ui.eye_update(&blank);
        assert!(ui.azr.page.missing.is_none());
        assert!(!ui.azr.page.status[0].contains("Auto NRZ"), "{:?}", ui.azr.page.status);
    }

    #[test]
    fn an_enabled_channel_without_samples_is_not_reported_off() {
        let (mut ui, requests, _results) = controlled(1);
        ui.last[0] = None;
        ui.m.ch[0].on = true;
        ui.m.eye_src = WaveId::Ch(0);
        for automatic in [false, true] {
            ui.azr.eye_auto.enabled = automatic;
            ui.eye_update(&Ui::blank_record());
            assert_eq!(
                ui.azr.page.missing,
                Some(["CH1 has no samples".into(), "Wait for a record on the source".into()])
            );
            assert!(requests.try_recv().is_err());
        }
    }

    #[test]
    fn invalidation_rejects_pending_work_even_with_the_same_reference_identity() {
        let (mut ui, requests, results) = controlled(1);
        ui.eye_make();
        let old = requests.try_recv().unwrap();
        let context = ui.auto_eye_context_key();
        let saved = ui.refs[0].take();
        ui.eye_update(&Ui::blank_record());
        ui.refs[0] = saved;
        assert_eq!(ui.auto_eye_context_key(), context);
        ui.eye_update(&Ui::blank_record());
        results.send(old.finish()).unwrap();
        ui.eye_auto_poll();
        assert_eq!(ui.azr.eye_auto.applied_results, 0);
        assert!(ui.azr.eye_res.is_none());

        // Replacing a reference explicitly discards its result and any pending work.
        let old = requests.try_recv().unwrap();
        let replacement = ui.refs[0].as_ref().unwrap().v.to_vec();
        ui.refs[0] = Some(reference(replacement, 1e-12, 0.0));
        ui.invalidate_reference_eye();
        results.send(old.finish()).unwrap();
        ui.eye_auto_poll();
        assert_eq!(ui.azr.eye_auto.applied_results, 0);
        assert!(ui.azr.eye_res.is_none());
        results.send(requests.try_recv().unwrap().finish()).unwrap();
        ui.eye_auto_poll();
        assert_eq!(ui.azr.eye_auto.applied_results, 1);
        assert!(ui.azr.eye_res.is_some());
    }

    /// A stopped Eye page analysing CH1 as `role`, with its job submitted and not yet completed.
    fn stopped_channel_eye(role: &str) -> (Ui, mpsc::Receiver<Job>, mpsc::SyncSender<Finished>, Job) {
        let (mut ui, requests, results) = controlled(1);
        let mut rec = Ui::blank_record();
        rec.dt = 1e-12;
        rec.ch[0] = ui.refs[0].as_ref().unwrap().v.to_vec();
        ui.last[0] = Some(rec.clone());
        ui.m.ch[0].on = true;
        ui.m.run = RunState::Stop;
        ui.m.view = AView::Eye;
        match role {
            "source" => ui.m.eye_src = WaveId::Ch(0),
            _ => ui.m.eye_b = Some(WaveId::Ch(0)),
        }
        ui.eye_update(&rec);
        let job = requests.try_recv().unwrap();
        (ui, requests, results, job)
    }

    /// Visibility is a gate, not an input: off and on again with no poll in between leaves the job valid, and its
    /// result is the one a fresh submit on the same state gives.
    #[test]
    fn a_channel_off_and_on_between_polls_publishes_the_fresh_result() {
        for role in ["source", "clock"] {
            let (mut ui, _requests, results, job) = stopped_channel_eye(role);
            let context = ui.auto_eye_context_key();
            ui.m.ch[0].on = false;
            ui.m.ch[0].on = true;
            assert_eq!(ui.auto_eye_context_key(), context);
            results.send(job.finish()).unwrap();
            ui.eye_auto_poll();
            assert_eq!(ui.azr.eye_auto.applied_results, 1, "{role}");

            let (mut fresh, _fresh_requests, fresh_results, fresh_job) = stopped_channel_eye(role);
            fresh_results.send(fresh_job.finish()).unwrap();
            fresh.eye_auto_poll();
            assert_eq!(fresh.azr.eye_auto.applied_results, 1, "{role}");
            assert_eq!(format!("{:?}", ui.azr.eye_res), format!("{:?}", fresh.azr.eye_res), "{role}");
            assert!(ui.azr.eye_res.is_some(), "{role}");
        }
    }

    /// A keyed setting changed while the channel is off changes the context key, so the old job is stale.
    #[test]
    fn a_keyed_setting_changed_while_off_discards_the_completion() {
        for role in ["source", "clock"] {
            for change in ["offset", "coupling"] {
                let (mut ui, _requests, results, job) = stopped_channel_eye(role);
                let context = ui.auto_eye_context_key();
                ui.m.ch[0].on = false;
                match change {
                    "offset" => ui.m.ch[0].offset += 0.5,
                    _ => {
                        ui.m.ch[0].coupling = if ui.m.ch[0].coupling == crate::model::Coupling::Ac {
                            crate::model::Coupling::Dc
                        } else {
                            crate::model::Coupling::Ac
                        }
                    }
                }
                ui.m.ch[0].on = true;
                assert_ne!(ui.auto_eye_context_key(), context, "{role} {change}");
                results.send(job.finish()).unwrap();
                ui.eye_auto_poll();
                assert_eq!(ui.azr.eye_auto.applied_results, 0, "{role} {change}");
                assert!(ui.azr.eye_res.is_none(), "{role} {change}");
            }
        }
    }

    /// STOP delivers no record, so only the poll sees a channel go off and come back while the worker runs, also
    /// while the page is not shown.
    #[test]
    fn a_gap_seen_only_by_the_poll_rejects_pending_work() {
        for (role, shown) in [("source", true), ("clock", true), ("source", false), ("clock", false)] {
            let (mut ui, requests, results, old) = stopped_channel_eye(role);
            let context = ui.auto_eye_context_key();
            if !shown {
                ui.m.view = AView::Scope;
            }
            ui.m.ch[0].on = false;
            ui.eye_auto_poll();
            ui.m.ch[0].on = true;
            ui.m.view = AView::Eye;
            assert_eq!(ui.auto_eye_context_key(), context, "the identity alone cannot reject the old job");
            results.send(old.finish()).unwrap();
            ui.eye_auto_poll();
            assert_eq!(ui.azr.eye_auto.applied_results, 0, "{role} shown={shown}");
            assert!(ui.azr.eye_res.is_none(), "{role} shown={shown}");
            assert!(requests.try_recv().is_ok(), "the returned input is analysed afresh");
        }
    }

    #[test]
    fn unrelated_sim_revisions_do_not_stale_a_pending_immutable_reference_eye() {
        let (mut ui, requests, results) = controlled(1);
        ui.eye_make();
        let job = requests.try_recv().unwrap();
        let key = ui.auto_eye_key();
        for revision in 2..40 {
            ui.replay.sim_revision = revision;
            std::sync::Arc::make_mut(&mut ui.refs[1].as_mut().unwrap().v)[0] = revision as f32;
            ui.step(0.01);
            assert_eq!(ui.auto_eye_key(), key);
            assert_eq!(ui.azr.eye_auto.submitted, 1);
            assert!(matches!(requests.try_recv(), Err(mpsc::TryRecvError::Empty)));
        }
        results.send(job.finish()).unwrap();
        ui.eye_auto_poll();
        assert_eq!((ui.azr.eye_auto.submitted, ui.azr.eye_auto.applied_results), (1, 1));
        assert!(ui.azr.eye_res.is_some());
        assert!(
            ui.azr.eye_auto.snapshot_caption().is_none(),
            "an unrelated SIM cannot label immutable R1 as a SIM snapshot"
        );
    }

    #[test]
    fn large_same_slot_sim_uses_one_flight_and_publishes_completed_snapshots_amid_fresh_captures() {
        let (mut ui, requests, results) = controlled(0);
        assert!(ui.auto_eye_large());
        ui.eye_make();
        let job = requests.try_recv().unwrap();
        assert_eq!(job.data.v.as_ref().len(), 300_000, "the full accepted record enters the worker");
        let EyeSamples::Reference(owner) = &job.data.v else { panic!("expected reference owner") };
        assert!(Arc::ptr_eq(owner, &ui.refs[0].as_ref().unwrap().v));
        let snapshot_sample = job.data.v.as_ref()[0];
        for revision in 2..40 {
            ui.replay.sim_revision = revision;
            std::sync::Arc::make_mut(&mut ui.refs[0].as_mut().unwrap().v)[0] =
                if revision % 2 == 0 { 0.9 } else { -0.9 };
            ui.step(0.01);
            assert_eq!(ui.azr.eye_auto.submitted, 1, "busy UI updates queue metadata, not another snapshot");
            assert!(ui.azr.eye_auto.summary.is_none(), "no synchronous full-record infer/fold ran on the UI path");
            assert!(matches!(requests.try_recv(), Err(mpsc::TryRecvError::Empty)));
        }
        assert_eq!(
            job.data.v.as_ref()[0],
            snapshot_sample,
            "fresh captures cannot mutate the accepted worker snapshot"
        );
        results.send(job.finish()).unwrap();
        ui.eye_auto_poll();
        assert_eq!(
            ui.azr.eye_auto.applied_results, 1,
            "a valid completed capture is published despite newer same-context data"
        );
        assert!(ui.azr.eye_auto.snapshot_caption().unwrap().contains("R1 #1 updating"));
        let density = ui.azr.eye.as_ref().unwrap().hits.as_ptr();
        let next = requests.try_recv().unwrap();
        assert_eq!(next.captures[0].revision, 39);
        for revision in 40..60 {
            ui.replay.sim_revision = revision;
            ui.step(0.01);
            assert_eq!(ui.azr.eye_auto.submitted, 2);
            assert_eq!(ui.azr.eye.as_ref().unwrap().hits.as_ptr(), density, "last completed capture remains visible");
            assert!(matches!(requests.try_recv(), Err(mpsc::TryRecvError::Empty)));
        }
        results.send(next.finish()).unwrap();
        ui.eye_auto_poll();
        assert_eq!(ui.azr.eye_auto.applied_results, 2);
        assert!(ui.azr.eye_auto.snapshot_caption().unwrap().contains("R1 #39 updating"));
        assert_eq!((ui.m.run, ui.replay.captures), (RunState::Stop, 0), "analysis cannot create acquisition counts");
    }

    #[test]
    fn large_sim_snapshot_rejects_changed_generator_or_eye_parameters() {
        for change_generator in [true, false] {
            let (mut ui, requests, results) = controlled(0);
            ui.eye_make();
            let old = requests.try_recv().unwrap();
            if change_generator {
                ui.m.sim_noise += 0.01;
            } else {
                ui.m.eye_ber *= 0.1;
            }
            ui.replay.sim_revision += 1;
            ui.step(0.01);
            results.send(old.finish()).unwrap();
            ui.eye_auto_poll();
            assert_eq!(ui.azr.eye_auto.applied_results, 0, "stale settings cannot become a labeled current snapshot");
            assert!(ui.azr.eye_res.is_none());
            let current = requests.try_recv().unwrap();
            assert_eq!(ui.azr.eye_auto.submitted, 2);
            results.send(current.finish()).unwrap();
            ui.eye_auto_poll();
            assert_eq!(ui.azr.eye_auto.applied_results, 1);
            assert!(ui.azr.eye_res.is_some());
        }
    }

    #[test]
    fn manual_rate_large_eye_uses_the_worker_without_enabling_automatic_rate_setup() {
        let (mut ui, requests, results) = controlled(0);
        ui.m.view = AView::Eye;
        ui.m.eye_from_record = false;
        ui.m.eye_rate = 10e9;
        assert!(!ui.azr.eye_auto.enabled);
        ui.analyzer_update();
        let job = requests.try_recv().unwrap();
        assert_eq!(job.requested_rate, Some(10e9));
        assert!(ui.azr.eye_res.is_none());
        results.send(job.finish()).unwrap();
        ui.eye_auto_poll();
        assert_eq!(ui.azr.eye_auto.applied_results, 1);
        assert_eq!(ui.m.eye_rate, 10e9);
        assert!(!ui.azr.eye_auto.enabled && !ui.m.eye_from_record);
        assert!(!ui.eye_rate_caption().contains("Est."));
        let pointer = ui.azr.eye.as_ref().unwrap().hits.as_ptr();
        ui.eye_set_place(EyePlace::Side);
        assert_eq!(ui.azr.eye.as_ref().unwrap().hits.as_ptr(), pointer);
        assert_eq!(ui.azr.eye_auto.submitted, 1);
    }

    /// A large record goes to the worker before the page's own check (`eye_rate_of_record`): a rate that was set and
    /// has under two samples a bit is said there too, with no job; a rate found from a faster record is dropped and
    /// the worker finds the rate of this one.
    #[test]
    fn a_large_record_says_that_a_set_rate_needs_a_faster_record() {
        let (mut ui, requests, _results) = controlled(0);
        ui.m.view = AView::Eye;
        // one sample a bit of the 1 ps record
        (ui.m.eye_from_record, ui.m.eye_rate) = (false, 1e12);
        ui.analyzer_update();
        assert!(requests.try_recv().is_err(), "no job for a rate the record cannot hold");
        assert!(ui.azr.page.status[0].contains("faster time base"), "{:?}", ui.azr.page.status);
        assert_eq!(ui.m.eye_rate, 1e12, "a rate that was set is kept");
        ui.m.eye_from_record = true;
        ui.analyzer_update();
        let job = requests.try_recv().expect("a job for the rate of this record");
        assert_eq!((job.requested_rate, ui.m.eye_rate), (None, 0.0));
    }

    #[test]
    fn native_channel_eye_uses_full_frame_and_ignores_interpolated_display_pan() {
        const NATIVE_POINTS: usize = 1_000_000;
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.run = RunState::Stop;
        ui.m.meas.clear();
        ui.m.meas2.clear();
        ui.m.ch[0].on = true;
        ui.m.deskew_ch[0] = 2e-12;
        let values: Vec<f32> = (0..NATIVE_POINTS).map(|i| if i / 100 % 2 == 0 { -1.0 } else { 1.0 }).collect();
        let expected_edges = oos_dsp::edges::edges(&values, 0.0, 0.1).len();
        let frame = std::sync::Arc::new(crate::board::Frame {
            seq: 17,
            dt: 5e-12,
            pre: NATIVE_POINTS / 2,
            ch: [values, vec![0.25; NATIVE_POINTS], Vec::new(), Vec::new()],
            ..Default::default()
        });
        let origin = -2.5e-6;
        let record = Record {
            t0: -2e-9,
            dt: 1e-12,
            ch: [vec![0.0; 3600], Vec::new(), Vec::new(), Vec::new()],
            triggered: true,
            partial: false,
            la: None,
            raw: Some(crate::wave::Raw {
                frame: frame.clone(),
                i0: 1000,
                i1: 1004,
                t0: origin + 1000.0 * frame.dt,
                conditioned: true,
            }),
            pairs: false,
            peak: false,
            point_sampled: false,
            input: Default::default(),
        };
        ui.last[0] = Some(record);
        ui.counts.records = 17;
        ui.counts.wfm_total = 17;
        ui.select_workspace_source(WaveId::Ch(0));
        ui.m.eye_src = WaveId::Ch(0);
        let sampled = ui.eye_samples(ui.last[0].as_ref().unwrap(), WaveId::Ch(0)).unwrap();
        assert_eq!((sampled.v.as_ref().len(), sampled.dt), (NATIVE_POINTS, 5e-12));
        assert!((sampled.t0 - (origin - 2e-12)).abs() < 1e-21);
        assert_eq!(sampled.v.as_ref().as_ptr(), frame.ch[0].as_ptr());
        let sampled_t0 = sampled.t0;
        let (worker, requests, results) = Worker::manual();
        ui.azr.eye_auto.worker = Some(worker);
        ui.eye_make();
        let job = requests.try_recv().unwrap();
        assert_eq!((job.data.v.as_ref().len(), job.data.dt), (NATIVE_POINTS, 5e-12));
        let EyeSamples::Native { frame: owner, channel } = &job.data.v else { panic!("expected native owner") };
        assert!(Arc::ptr_eq(owner, &frame));
        assert_eq!(*channel, 0);
        assert_eq!(owner.ch[1].len(), NATIVE_POINTS, "the owner also retains unselected channels");
        assert_eq!(job.data.v.as_ref(), frame.ch[0]);
        assert_eq!(job.data.t0, sampled_t0);
        let key = ui.auto_eye_key();
        for pan in 0..20 {
            let screen = ui.last[0].as_mut().unwrap();
            screen.t0 += 1e-9;
            screen.dt *= 1.1;
            screen.ch[0] = vec![0.125; 3600];
            let raw = screen.raw.as_mut().unwrap();
            raw.i0 = 1000 + pan * 17;
            raw.i1 = raw.i0 + 4;
            raw.t0 = origin + raw.i0 as f64 * frame.dt;
            ui.step(0.01);
            assert_eq!(ui.auto_eye_key(), key, "display buffers and gates cannot change native capture identity");
            assert_eq!(ui.azr.eye_auto.submitted, 1);
            assert!(matches!(requests.try_recv(), Err(mpsc::TryRecvError::Empty)));
        }
        let screen = ui.last[0].as_mut().unwrap();
        let latest = Arc::make_mut(&mut screen.raw.as_mut().unwrap().frame);
        latest.ch[0][0] = -0.75;
        assert_eq!(job.data.v.as_ref()[0], -1.0, "replacing the native frame leaves the job immutable");
        ui.m.ch[0].bw = BW_20M;
        ui.step(0.01);
        results.send(job.finish()).unwrap();
        ui.eye_auto_poll();
        assert_eq!(ui.azr.eye_auto.applied_results, 0, "changed CH conditioning rejects the older native job");
        let current = requests.try_recv().unwrap();
        assert_eq!(ui.azr.eye_auto.submitted, 2);
        assert_eq!(current.data.v.as_ref()[0], -0.75);
        results.send(current.finish()).unwrap();
        ui.eye_auto_poll();
        assert_eq!(ui.azr.page.edges, expected_edges as u64);
        let summary = ui.azr.eye_auto.summary.as_ref().unwrap();
        assert!((summary.samples_per_ui - 100.0).abs() < 0.01, "native density, not the interpolated screen dt");
        assert!(ui.azr.eye_auto.snapshot_caption().unwrap().contains("CH1 #17"));
        let record = ui.last[0].as_ref().unwrap().clone();
        ui.m.acq = AcqMode::HiRes;
        ui.eye_update(&record);
        assert!(ui.azr.eye_res.is_none() && ui.azr.page.status[1].contains("HiRes"));
        assert!(ui.eye_samples(&record, WaveId::Ch(0)).is_none());
        // the plot notice names the acquisition as the cause, not a missing record
        assert_eq!(ui.eye_missing_notice(ui.eye_current_missing().unwrap()), ui.azr.page.status);
        ui.m.acq = AcqMode::Normal;
        let mut envelope = record;
        std::sync::Arc::make_mut(&mut envelope.raw.as_mut().unwrap().frame).envelope = true;
        ui.eye_update(&envelope);
        assert!(ui.azr.eye_res.is_none() && ui.azr.page.status[1].contains("Envelope"));
    }

    #[test]
    fn full_eye_owns_its_header_while_side_and_floating_eye_keep_waveform_info() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.set_offline(true);
        ui.m.view = AView::Eye;
        ui.m.eye_place = EyePlace::Full;
        let mut canvas = Canvas::new(W, H);
        canvas.clear(BG);
        let blank = canvas.px.clone();
        ui.draw_info(&mut canvas);
        assert_eq!(
            canvas.px, blank,
            "Reference R1 / waveform captions cannot overwrite the Full Eye source/settings/Close header"
        );
        ui.m.eye_place = EyePlace::Side;
        ui.draw_info(&mut canvas);
        assert_ne!(canvas.px, blank);
        canvas.clear(BG);
        ui.m.eye_place = EyePlace::Full;
        ui.workspace.eye_float = Some(Rect::new(300, 100, 400, 250));
        ui.draw_info(&mut canvas);
        assert_ne!(canvas.px, blank, "a floating Eye leaves the waveform canvas's own information visible");
    }

    #[test]
    fn reference_badge_keeps_slot_identity_and_native_rate_in_two_compact_rows() {
        let ui = crate::ui::testkit::demo_ui();
        let mut wave = reference(vec![-1.0, 1.0], 20e-12, 0.0);
        wave.label = "Capture_信号_very_long_file_name_".repeat(8);
        wave.vpd = 0.25;
        let (name, readout) = ui.ref_badge_lines(0, &wave, 200);
        assert!(name.starts_with("R1 ") && name.ends_with("..."));
        assert!(ui.fonts().sb.width(&name) <= 188);
        assert_eq!(readout, "250 mV/div · 50 GSa/s");
        assert!(ui.ref_badge_lines(9, &wave, 36).0.starts_with("R10"));
        let mut canvas = Canvas::new(400, 100);
        let color = REF_COLORS[0].1;
        ui.draw_ref_badge(&mut canvas, Rect::new(0, 0, 400, 100), 10, color, 0, &wave);
        let rows: Vec<_> =
            (0..canvas.h).filter(|&y| (0..canvas.w).any(|x| canvas.px[(y * canvas.w + x) as usize] == color)).collect();
        assert_eq!(rows.last().unwrap() - rows.first().unwrap() + 1, 34);
    }

    #[test]
    fn twenty_million_point_acquisition_caption_fits_without_duplicate_live_controls() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.set_offline(true);
        ui.refs[0] = Some(reference(vec![0.0; 20_000_000], 5e-12, -50e-6));
        let buttons = ui.top_buttons();
        assert_eq!(buttons.iter().filter(|button| button.0 == TopBtn::Live).count(), 1);
        assert!(ui.footer_rects().4.is_none(), "the visible top Live action replaces the duplicate footer action");
        let width = buttons[0].2.x - 12 - 166;
        let caption = ui.top_acq_caption(width).0;
        assert!(caption.contains("REF") && caption.contains("200 GSa/s") && caption.contains("20.0 Mpts"), "{caption}");
        assert!(
            ui.fonts().s.width(&caption) <= width,
            "caption {:?} width={} room={width}",
            caption,
            ui.fonts().s.width(&caption)
        );
        assert!(buttons[0].2.x > Ui::SINGLE_BTN.x + Ui::SINGLE_BTN.w);
        for (_, _, button) in buttons {
            assert!(button.w >= 40 && ui.top_hit(button).h >= 40);
        }
        ui.stick.mounted = true;
        ui.net.wlan_stick = true;
        let room = ui.top_buttons()[0].2.x - 12 - 166;
        let caption = ui.top_acq_caption(room).0;
        assert!(caption.contains("REF") && caption.contains("20.0 Mpts"));
        assert!(ui.fonts().s.width(&caption) <= room);
        ui.full.on = true;
        assert!(ui.footer_rects().4.is_some(), "expanded scope keeps Live reachable while its top bar is hidden");
    }

    #[test]
    fn long_reference_analysis_ignores_display_geometry_and_keeps_all_native_edges() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.set_offline(true);
        let values: Vec<_> = (0..300_000).map(|i| if i / 100 % 2 == 0 { -1.0 } else { 1.0 }).collect();
        let expected_edges = oos_dsp::edges::edges(&values, 0.0, 0.1).len();
        let native_pointer = values.as_ptr();
        ui.refs[0] = Some(reference(values, 1e-12, -150e-9));
        ui.select_workspace_source(WaveId::Ref(0));
        ui.eye_make();
        let key = ui.auto_eye_key();
        assert_eq!(ui.azr.eye_auto.submitted, 1);
        ui.eye_set_place(EyePlace::Side);
        ui.eye_col.big = Some(3);
        assert_eq!(ui.auto_eye_key(), key);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while ui.azr.eye_auto.applied_results == 0 {
            ui.step(0.01);
            assert!(std::time::Instant::now() < deadline, "{:?}", ui.azr.page.status);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let eye = ui.azr.eye.as_ref().unwrap();
        assert_eq!((eye.w, eye.h), (DENSITY_WIDTH, DENSITY_HEIGHT));
        assert_eq!(ui.azr.page.edges, expected_edges as u64);
        assert_eq!(ui.refs[0].as_ref().unwrap().v.as_ptr(), native_pointer);
        let density_pointer = eye.hits.as_ptr();
        let figures = (
            ui.azr.eye_res.as_ref().unwrap().0.amplitude.to_bits(),
            ui.azr.eye_res.as_ref().unwrap().1.rms.to_bits(),
            ui.azr.eye_res.as_ref().unwrap().2.to_bits(),
        );
        for place in [EyePlace::Under, EyePlace::Full, EyePlace::Side] {
            ui.eye_set_place(place);
            ui.m.zdelay += 10e-9;
            ui.render(&mut Canvas::new(W, H));
            assert_eq!(ui.azr.eye.as_ref().unwrap().hits.as_ptr(), density_pointer);
            assert_eq!((ui.azr.eye_auto.submitted, ui.azr.eye_auto.applied_results, ui.azr.page.records), (1, 1, 1));
            assert_eq!(
                (
                    ui.azr.eye_res.as_ref().unwrap().0.amplitude.to_bits(),
                    ui.azr.eye_res.as_ref().unwrap().1.rms.to_bits(),
                    ui.azr.eye_res.as_ref().unwrap().2.to_bits()
                ),
                figures
            );
        }
        assert_eq!((ui.m.run, ui.replay.captures), (RunState::Stop, 0));
    }

    #[test]
    fn large_job_preserves_processed_data_and_independently_timed_companions() {
        let (mut ui, requests, _) = controlled(1);
        let mut rec = Ui::blank_record();
        rec.dt = 2e-12;
        rec.t0 = -20e-12;
        rec.ch[0] = (0..150_100).map(|i| (i % 5) as f32).collect();
        ui.last[0] = Some(rec.clone());
        ui.m.ch[0].on = true;
        ui.m.deskew_ch[0] = 3e-12;
        ui.m.view = AView::Eye;
        ui.m.eye_src = WaveId::Ch(0);
        ui.m.eye_b = Some(WaveId::Ref(0));
        ui.m.eye_rail = Some(WaveId::Ref(2));
        ui.m.deskew_ref[0] = 2e-12;
        ui.m.deskew_ref[2] = 5e-12;
        ui.refs[2] = Some(reference(vec![0.1, 0.2, f32::NAN, 0.3], 3e-12, 4e-12));
        ui.eye_update(&rec);
        let job = requests.try_recv().expect("the long clock sends all inputs to the worker");
        let EyeSamples::Processed(values) = &job.data.v else { panic!("expected owned processed samples") };
        assert_eq!(values, &rec.ch[0]);
        assert_ne!(values.as_ptr(), rec.ch[0].as_ptr());
        let clock = job.clock.as_ref().unwrap();
        let rail = job.rail.as_ref().unwrap();
        for (wave, slot) in [(clock, 0), (rail, 2)] {
            let EyeSamples::Reference(owner) = &wave.v else { panic!("expected reference owner") };
            assert!(Arc::ptr_eq(owner, &ui.refs[slot].as_ref().unwrap().v));
        }
        let source = ui.eye_samples(&rec, ui.m.eye_src).unwrap();
        let clock_input = ui.eye_samples(&rec, ui.m.eye_b.unwrap()).unwrap();
        let (data, old_clock, dt, t0) = Ui::eye_pair(&source, &clock_input).unwrap();
        let n = data.len();
        assert_eq!(eye_common_grid(&job.data, clock), Some((dt, t0, n)));
        assert_eq!(eye_on_grid(job.data.view(), t0, dt, n).as_ref(), data.as_ref());
        let aligned_clock = eye_on_grid(clock.view(), t0, dt, n);
        assert_eq!(aligned_clock.as_ref(), old_clock.as_ref());
        assert_eq!(old_clock.as_ptr(), ui.refs[0].as_ref().unwrap().v.as_ptr());
        assert_eq!(aligned_clock.as_ptr(), clock.v.as_ref().as_ptr(), "a matching grid borrows the clock");
        let old_rail = ui.eye_samples(&rec, ui.m.eye_rail.unwrap()).unwrap();
        let old_rail = eye_on_grid(old_rail.view(), t0, dt, n);
        let aligned_rail = eye_on_grid(rail.view(), t0, dt, n);
        assert!(aligned_rail.iter().any(|v| v.is_finite()) && aligned_rail[n - 1].is_nan());
        assert!(aligned_rail.iter().zip(old_rail.iter()).all(|(a, b)| a.to_bits() == b.to_bits()));
    }

    #[test]
    fn synchronous_eye_borrows_reference_and_processed_inputs() {
        let (mut ui, requests, _) = controlled(1);
        let mut rec = Ui::blank_record();
        rec.dt = 1e-12;
        rec.ch[0] = (0..4000).map(|i| if i / 50 % 2 == 0 { -1.0 } else { 1.0 }).collect();
        ui.refs[0] = Some(reference(rec.ch[0].clone(), rec.dt, rec.t0));
        ui.m.ch[0].on = true;
        ui.m.view = AView::Eye;
        ui.m.eye_src = WaveId::Ref(0);
        ui.m.eye_b = Some(WaveId::Ch(0));
        ui.last[0] = Some(rec.clone());
        let source = ui.eye_samples(&rec, WaveId::Ref(0)).unwrap();
        let clock = ui.eye_samples(&rec, WaveId::Ch(0)).unwrap();
        let (data, clock, _, _) = Ui::eye_pair(&source, &clock).unwrap();
        assert_eq!(data.as_ptr(), ui.refs[0].as_ref().unwrap().v.as_ptr());
        assert_eq!(clock.as_ptr(), rec.ch[0].as_ptr());
        assert_eq!(data.as_ref(), clock.as_ref());
        ui.azr.eye_auto.enabled = true;
        ui.m.eye_from_record = true;
        ui.eye_update(&rec);
        assert!(ui.azr.eye_auto.summary.is_some());
        assert!(ui.azr.eye_res.is_some());
        assert!(requests.try_recv().is_err());
        assert_eq!(ui.azr.eye_auto.submitted, 0);
    }

    #[test]
    fn companion_clock_and_rail_deskew_change_identity_and_align_only_the_physical_overlap() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.refs[0] = Some(reference((0..50).map(|v| v as f32).collect(), 1e-9, 10e-9));
        ui.refs[1] = Some(reference((100..150).map(|v| v as f32).collect(), 2e-9, 14e-9));
        ui.refs[2] = Some(reference((0..50).map(|v| v as f32).collect(), 1e-9, 10e-9));
        ui.m.eye_src = WaveId::Ref(0);
        ui.m.eye_b = Some(WaveId::Ref(1));
        ui.m.eye_rail = Some(WaveId::Ref(2));
        let before = ui.auto_eye_key();
        ui.m.deskew_ref[1] = 3e-9;
        let clock_changed = ui.auto_eye_key();
        assert_ne!(clock_changed, before);
        ui.m.deskew_ref[2] = 5e-9;
        assert_ne!(ui.auto_eye_key(), clock_changed);
        let blank = Ui::blank_record();
        let source = ui.eye_samples(&blank, WaveId::Ref(0)).unwrap();
        let clock_input = ui.eye_samples(&blank, WaveId::Ref(1)).unwrap();
        let (data, clock, dt, t0) = Ui::eye_pair(&source, &clock_input).unwrap();
        assert!((t0 - 11e-9).abs() < 1e-22 && (dt - 1e-9).abs() < 1e-22);
        assert_eq!(data.len(), 49);
        assert_eq!(clock.len(), 49);
        assert!((data[0] - 1.0).abs() < 1e-5 && (clock[0] - 100.0).abs() < 1e-5);
        assert!((data[48] - 49.0).abs() < 1e-5 && (clock[48] - 124.0).abs() < 1e-5);
        let rail = ui.eye_samples(&blank, WaveId::Ref(2)).unwrap();
        let aligned = eye_on_grid(rail.view(), t0, dt, data.len());
        assert!(matches!(aligned, Cow::Owned(_)));
        assert!((aligned[0] - 6.0).abs() < 1e-5 && aligned[48].is_nan());
        assert_eq!(ui.refs[1].as_ref().unwrap().t0, 14e-9, "native metadata is immutable");
        ui.m.deskew_ref[1] = 1000e-9;
        assert!(Ui::eye_pair(&source, &ui.eye_samples(&blank, WaveId::Ref(1)).unwrap()).is_none());
    }
}
