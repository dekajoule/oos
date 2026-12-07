// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Timed, cached math over acquired, stored and earlier math waveforms.
use super::worker::Worker;
use super::*;
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::Arc,
};

const BACKGROUND: usize = 262_144;
const MAX_POINTS: usize = 32_000_000;
const MAX_CONV_TERMS: usize = 16_000_000;

pub(super) struct Signal {
    pub input: crate::wave::SampleKind,
    pub t0: f64,
    pub dt: f64,
    pub v: Samples,
}
/// The samples of a math source or result. A channel of the acquired frame stays in the frame (`Raw::frame`) when the
/// job reads all of it: the job shares the frame, so the frame loop does not copy a deep record (10 M points) for each
/// math step.
#[derive(Clone)]
pub(super) enum Samples {
    Owned(Arc<Vec<f32>>),
    /// Channel `.1` of the frame, whole. A job that shares the frame keeps all of it alive until it is computed, also
    /// after a newer record replaced it; so it shares the frame only when it reads every channel the frame holds and
    /// the frame has no logic words, and otherwise copies the channels it reads, as it did before (`shares_frame`).
    /// A shared frame then holds exactly what the copies would: the sizing of docs/memory.md (about 1474 MiB of
    /// working sets under the warning at 1536 MiB) leaves no room for any part of a second record, and a frame of four
    /// 31.25 M point channels is 477 MiB, where two or three of its channels copied are 238 or 357 MiB. A frame a job
    /// holds also costs one allocation where a step takes it back: `Arc::make_mut` (the average) copies it and
    /// `Arc::try_unwrap` fails, so the next frame gets new vectors. The frame itself is never changed.
    Frame(Arc<crate::board::Frame>, usize),
}
/// Whether a job that reads the channels `read` of `frame` shares it rather than copying them: only when it would keep
/// nothing alive that it does not read, no other channel and no logic words (`Samples::Frame`).
fn shares_frame(frame: &crate::board::Frame, read: &[bool; NCH]) -> bool {
    frame.la.as_ref().is_none_or(|la| la.words.is_empty()) && frame.ch.iter().zip(read).all(|(v, &r)| r || v.is_empty())
}
/// The inputs of a job with the channels of a frame copied where sharing it would hold more (`shares_frame`).
fn share_or_copy(inputs: &mut [(usize, Arc<Signal>)]) {
    let frame = |w: &Signal| match &w.v {
        Samples::Frame(f, c) => Some((Arc::clone(f), *c)),
        Samples::Owned(_) => None,
    };
    let copy: Vec<Option<Vec<f32>>> = inputs
        .iter()
        .map(|(_, w)| {
            let (f, c) = frame(w)?;
            let mut read = [false; NCH];
            for (g, d) in inputs.iter().filter_map(|(_, w)| frame(w)) {
                read[d] |= Arc::ptr_eq(&f, &g);
            }
            (!shares_frame(&f, &read)).then(|| f.ch[c].clone())
        })
        .collect();
    for ((_, w), v) in inputs.iter_mut().zip(copy) {
        if let Some(v) = v {
            *w = Arc::new(Signal { input: w.input, t0: w.t0, dt: w.dt, v: v.into() });
        }
    }
}
impl std::ops::Deref for Samples {
    type Target = [f32];
    fn deref(&self) -> &[f32] {
        match self {
            Samples::Owned(v) => v,
            Samples::Frame(f, c) => &f.ch[*c],
        }
    }
}
impl From<Vec<f32>> for Samples {
    fn from(v: Vec<f32>) -> Samples {
        Samples::Owned(Arc::new(v))
    }
}
struct Job {
    slot: usize,
    key: u64,
    /// an FFT's settings (`math_settings_key`): its answer becomes the last spectrum (`State::last_fft`)
    fft: Option<u64>,
    config: MathCh,
    expr: String,
    inputs: Vec<(usize, Arc<Signal>)>,
}
struct Answer {
    slot: usize,
    key: u64,
    fft: Option<u64>,
    signal: Result<Arc<Signal>, &'static str>,
}
/// What `math_fit_tick` watches of a channel: operation, source A, source B, scale.
type Sig = (String, usize, usize, usize);
/// A math channel's last result and the key it was computed for.
type Cached = Option<(u64, Result<Arc<Signal>, &'static str>)>;

/// The math channels as the screen keeps them (ADR 0062).
pub(super) struct Math {
    /// the Math menu's category, kept when the operation is Off
    pub family: MathFamily,
    /// the results, their worker and the scales to refit; drawing reads it through `&self`
    pub state: std::cell::RefCell<State>,
}

impl Default for Math {
    fn default() -> Math {
        Math { family: MathFamily::Arith, state: Default::default() }
    }
}

#[derive(Default)]
pub(super) struct State {
    cache: [Cached; NMATH],
    /// the last spectrum of each FFT channel and the settings it was made with (`math_settings_key`): shown while a
    /// newer one is computed or while its channel's records are min/max pairs between raw ones (`fft_held`), so the
    /// trace does not blink or vanish on deep records
    last_fft: [Option<(u64, Arc<Signal>)>; NMATH],
    worker: Option<Worker<Job, Answer>>,
    /// (operation, source A, source B, scale) of each channel at the last tick, and which channels wait to be refitted
    sig: [Option<Sig>; NMATH],
    fit_pending: [bool; NMATH],
}
impl State {
    /// After a recall: the setup's own scales stand, the next tick starts tracking again.
    pub(super) fn forget_fit(&mut self) {
        self.sig = Default::default();
        self.fit_pending = [false; NMATH];
    }
}

fn open_worker() -> Worker<Job, Answer> {
    Worker::spawn("waveform-math", |job: Job| Answer {
        slot: job.slot,
        key: job.key,
        fft: job.fft,
        signal: compute_job(&job).map(Arc::new),
    })
    .expect("start bounded math worker")
}

/// The native frame a math channel takes the record's channel from: not min/max pairs, and not under a HiRes record,
/// whose averaged points are what the record represents (the frame holds the samples before the average).
fn math_raw(r: &crate::wave::Record) -> Option<&crate::wave::Raw> {
    r.raw.as_ref().filter(|x| !x.frame.envelope && r.input != crate::wave::SampleKind::HiRes)
}

/// Sample only within the source's physical record (`v`, its first sample at `t0`, `dt` apart). Never extrapolate a
/// rail. The caller resolves the samples once (`Samples` derefs per call).
fn sample(v: &[f32], t0: f64, dt: f64, time: f64) -> f32 {
    let x = (time - t0) / dt;
    let nearest = x.round();
    let x = if (x - nearest).abs() < 1e-6 { nearest } else { x };
    if x < 0.0 || x > v.len().saturating_sub(1) as f64 {
        return f32::NAN;
    }
    let i = x.floor() as usize;
    let a = v[i];
    let fraction = (x - i as f64) as f32;
    if fraction == 0.0 {
        return a;
    }
    let b = v.get(i + 1).copied().unwrap_or(a);
    a + (b - a) * fraction
}

fn compute_job(job: &Job) -> Result<Signal, &'static str> {
    if job.inputs.is_empty() {
        return Err("No source data");
    }
    let start = job.inputs.iter().map(|(_, w)| w.t0).fold(f64::NEG_INFINITY, f64::max);
    let end =
        job.inputs.iter().map(|(_, w)| w.t0 + w.v.len().saturating_sub(1) as f64 * w.dt).fold(f64::INFINITY, f64::min);
    // The common grid cannot claim more detail than its slowest input.
    let dt = job.inputs.iter().map(|(_, w)| w.dt).fold(0.0f64, f64::max);
    if !start.is_finite() || !end.is_finite() || !dt.is_finite() || dt <= 0.0 || end < start {
        return Err("Sources do not overlap");
    }
    let n = (((end - start) / dt + 1e-6).floor() as usize).saturating_add(1);
    if n > MAX_POINTS {
        return Err("Math record exceeds 32M points");
    }
    // Direct convolution is quadratic on the common grid. Reject it before
    // allocating aligned copies or monopolizing the sole background worker.
    if job.config.op == MathOp::Conv && n.checked_mul(n).is_none_or(|work| work > MAX_CONV_TERMS) {
        return Err("Convolution kernel too long; use a shorter reference");
    }
    let aligned: Vec<_> = job
        .inputs
        .iter()
        .map(|(id, w)| {
            let v: &[f32] = &w.v;
            (*id, (0..n).map(|i| sample(v, w.t0, w.dt, start + i as f64 * dt)).collect::<Vec<_>>())
        })
        .collect();
    let c = job.config;
    let input = job
        .inputs
        .iter()
        .map(|(_, w)| w.input)
        .find(|k| k.timing_problem().is_some())
        .or_else(|| job.inputs.iter().map(|(_, w)| w.input).find(|k| *k != crate::wave::SampleKind::Raw))
        .unwrap_or_default();
    let v = if c.op == MathOp::Expr {
        let e = parse_expr(&job.expr).map_err(|_| "Invalid formula")?;
        let mut sources = vec![&[][..]; MATH_SOURCES];
        for (id, data) in &aligned {
            sources[*id] = data;
        }
        e.eval_sources(&sources, start, dt, n)
    } else {
        let a = &aligned[0].1;
        if c.op == MathOp::Fft {
            if let Some(reason) = input.timing_problem() {
                return Err(reason);
            }
            if oos_dsp::math::finite_span(a).is_none() {
                return Err("FFT needs a record without missing samples");
            }
            let (df, spectrum) = oos_dsp::math::spectrum(a, dt, c.win);
            return Ok(Signal {
                input: crate::wave::SampleKind::Raw,
                t0: 0.0,
                dt: df,
                v: spectrum.iter().map(|&v| oos_dsp::math::dbv(v) as f32).collect::<Vec<_>>().into(),
            });
        }
        let b = aligned.get(1).map_or(&[][..], |x| x.1.as_slice());
        let mut v = compute(c.op, a, b, dt, c.fc as f64, c.bw as f64);
        if c.op == MathOp::Lin {
            for v in &mut v {
                *v = c.lin.0 * *v + c.lin.1;
            }
        }
        v
    };
    Ok(Signal { input, t0: start, dt, v: v.into() })
}

impl Ui {
    /// A new operation or source refits that channel's scale and offset to its result (as Autoscale does), whichever
    /// way it was set (menu, SCPI). A scale set in the same step wins; a channel whose record is not ready waits.
    pub(super) fn math_fit_tick(&mut self) {
        for k in 0..NMATH {
            let c = self.m.math_ch(k);
            let sig = (format!("{:?}", c.op), c.a, c.b, c.scale);
            // a new FFT unit started the scale from the source channel (`Model::fft_put_unit`); the source's own V/div
            // is known here, also of a reference: refit it once, unless a scale was set since (that clears the flag)
            if c.unit_fit {
                let scale = if c.op == MathOp::Fft {
                    crate::math::fft_start_scale(c.vrms, f64::from(self.math_source_vpd(k)))
                } else {
                    c.scale
                };
                if k == self.m.math_sel {
                    (self.m.math_scale, self.m.fft_unit_fit) = (scale, false);
                } else {
                    (self.m.maths[k].scale, self.m.maths[k].unit_fit) = (scale, false);
                }
                self.math.state.borrow_mut().sig[k] = Some((sig.0, sig.1, sig.2, scale));
                continue;
            }
            {
                let mut st = self.math.state.borrow_mut();
                match st.sig[k].replace(sig.clone()) {
                    Some(old) if old.3 != sig.3 => st.fit_pending[k] = false,
                    Some(old) if old.0 != sig.0 || old.1 != sig.1 || old.2 != sig.2 => st.fit_pending[k] = true,
                    _ => {}
                }
                if !st.fit_pending[k] {
                    continue;
                }
                if c.op == MathOp::Off || c.op == MathOp::Fft {
                    st.fit_pending[k] = false;
                    continue;
                }
            }
            if matches!(self.math_record(k), Ok(Some(_))) {
                self.math_fit(k);
                let (scale, mut st) = (self.m.math_ch(k).scale, self.math.state.borrow_mut());
                st.fit_pending[k] = false;
                if let Some(s) = st.sig[k].as_mut() {
                    s.3 = scale;
                }
            }
        }
    }

    /// The largest V/div among the sources math channel `k` reads (1 V/div when it reads none).
    pub(super) fn math_source_vpd(&self, k: usize) -> f32 {
        let ids = self.math_inputs(k).unwrap_or_default();
        let v = ids
            .iter()
            .filter_map(|&id| {
                if id < NCH {
                    Some(self.m.ch[id].volts_per_div())
                } else if id >= MATH_REF_BASE {
                    self.refs.get(id - MATH_REF_BASE).and_then(|r| r.as_ref()).map(|r| r.vpd)
                } else {
                    None
                }
            })
            .fold(0.0f32, f32::max);
        if v > 0.0 {
            v
        } else {
            1.0
        }
    }

    pub(super) fn math_source_ids(&self, below: usize) -> Vec<usize> {
        (0..n_ch())
            .chain(NCH..NCH + below.min(NMATH))
            .chain((0..NREF).filter(|&r| self.refs[r].is_some()).map(|r| MATH_REF_BASE + r))
            .collect()
    }

    fn math_inputs(&self, k: usize) -> Result<Vec<usize>, &'static str> {
        let c = self.m.math_ch(k);
        if c.op == MathOp::Off {
            return Err("Off");
        }
        if c.op == MathOp::Expr {
            let parsed = parse_expr(&self.m.math_expr[k]).map_err(|_| "Invalid formula")?;
            if !parsed.used_sources.is_empty() {
                return Ok(parsed.used_sources);
            }
            // A constant/time expression follows the selected source or last record.
            return Ok(vec![if self.record_mode() { MATH_REF_BASE + self.active_reference() } else { 0 }]);
        }
        Ok(if c.op.two_sources() { vec![c.a, c.b] } else { vec![c.a] })
    }

    fn math_key(&self, k: usize) -> Result<u64, &'static str> {
        if k >= NMATH {
            return Err("Invalid math slot");
        }
        let mut h = DefaultHasher::new();
        let c = self.m.math_ch(k);
        // Display scale/offset are deliberately excluded: they cannot change samples.
        (
            format!("{:?}", c.op),
            c.a,
            c.b,
            c.fc.to_bits(),
            c.bw.to_bits(),
            format!("{:?}", c.win),
            c.lin.0.to_bits(),
            c.lin.1.to_bits(),
            &self.m.math_expr[k],
        )
            .hash(&mut h);
        for id in self.math_inputs(k)? {
            id.hash(&mut h);
            if id < NCH {
                self.source_time_shift(WaveId::Ch(id)).to_bits().hash(&mut h);
            } else if id >= MATH_REF_BASE {
                self.source_time_shift(WaveId::Ref(id - MATH_REF_BASE)).to_bits().hash(&mut h);
            }
            if id < NCH {
                let r = self.last[0].as_ref().ok_or("No acquired record")?;
                r.input.hash(&mut h);
                r.peak.hash(&mut h);
                r.pairs.hash(&mut h);
                if let Some(raw) = math_raw(r) {
                    let v = &raw.frame.ch[id];
                    if v.is_empty() {
                        return Err("Source has no data");
                    }
                    (
                        raw.frame.seq,
                        v.as_ptr() as usize,
                        v.len(),
                        raw.frame.dt.to_bits(),
                        (raw.t0 - raw.i0 as f64 * raw.frame.dt).to_bits(),
                    )
                        .hash(&mut h);
                } else {
                    if r.ch[id].is_empty() {
                        return Err("Source has no data");
                    }
                    (self.counts.wfm_total, r.ch[id].as_ptr() as usize, r.ch[id].len(), r.t0.to_bits(), r.dt.to_bits())
                        .hash(&mut h);
                }
            } else if id < MATH_REF_BASE {
                let other = id - NCH;
                if other >= k {
                    return Err("Math cycle/forward source");
                }
                if self.m.math_ch(other).op == MathOp::Fft {
                    return Err("FFT is a frequency-domain source");
                }
                self.math_key(other)?.hash(&mut h);
            } else {
                let r = self.refs.get(id - MATH_REF_BASE).and_then(Option::as_ref).ok_or("Reference is empty")?;
                r.input.hash(&mut h);
                if r.v.is_empty() {
                    return Err("Reference is empty");
                }
                (
                    r.v.as_ptr() as usize,
                    r.v.len(),
                    r.t0.to_bits(),
                    r.dt.to_bits(),
                    self.workflow_epoch,
                    self.replay.sim_revision,
                )
                    .hash(&mut h);
            }
        }
        Ok(h.finish())
    }

    pub(super) fn math_source_record(&self, id: usize, below: usize) -> Option<Arc<Signal>> {
        if id < NCH {
            let r = self.last[0].as_ref()?;
            if let Some(raw) = math_raw(r) {
                return Some(Arc::new(Signal {
                    input: if r.peak { crate::wave::SampleKind::Peak } else { r.input },
                    t0: self.source_time_origin(WaveId::Ch(id), raw.t0 - raw.i0 as f64 * raw.frame.dt),
                    dt: raw.frame.dt,
                    v: Samples::Frame(Arc::clone(&raw.frame), id),
                }));
            }
            return Some(Arc::new(Signal {
                input: self.wave_input(r, WaveId::Ch(id)),
                t0: self.source_time_origin(WaveId::Ch(id), r.t0),
                dt: r.dt,
                v: r.ch[id].clone().into(),
            }));
        }
        if id < MATH_REF_BASE {
            return (id - NCH < below).then(|| self.math_record(id - NCH).ok().flatten()).flatten();
        }
        let r = self.refs.get(id - MATH_REF_BASE)?.as_ref()?;
        Some(Arc::new(Signal {
            input: r.input,
            t0: self.source_time_origin(WaveId::Ref(id - MATH_REF_BASE), r.t0),
            dt: r.dt,
            v: Samples::Owned(Arc::clone(&r.v)),
        }))
    }

    /// The top of the spectrum math channel `k` shows with the whole band (half its record's sample rate), when the
    /// channel is an FFT with a record.
    pub(crate) fn math_fft_nyquist(&self, k: usize) -> Option<f64> {
        if self.m.math_ch(k).op != MathOp::Fft {
            return None;
        }
        let w = self.math_record(k).ok().flatten()?;
        (w.v.len() > 1).then(|| w.dt * (w.v.len() - 1) as f64)
    }

    pub(super) fn math_record(&self, k: usize) -> Result<Option<Arc<Signal>>, &'static str> {
        let fft = self.m.math_ch(k).op == MathOp::Fft;
        let settings = self.math_settings_key(k);
        // an FFT's last spectrum, while a newer one is not there (`State::last_fft`)
        let last = |state: &State| {
            state.last_fft[k].as_ref().filter(|(s, _)| fft && *s == settings).map(|(_, signal)| signal.clone())
        };
        let key = self.math_key(k);
        {
            let mut state = self.math.state.borrow_mut();
            if let Some(worker) = &mut state.worker {
                if let Ok(answer) = worker.poll() {
                    // a spectrum of a record that a newer one has replaced meanwhile is still the newest spectrum:
                    // at 1 M points every record came in before the last one's spectrum was done, and none was shown
                    if let (Some(settings), Ok(signal)) = (answer.fft, &answer.signal) {
                        state.last_fft[answer.slot] = Some((settings, signal.clone()));
                    }
                    state.cache[answer.slot] = Some((answer.key, answer.signal));
                }
            }
            if let (Ok(key), Some((stored, value))) = (&key, &state.cache[k]) {
                if stored == key {
                    let value = value.clone();
                    if let Ok(signal) = &value {
                        if fft {
                            state.last_fft[k] = Some((settings, signal.clone()));
                        }
                    }
                    return value.map(Some);
                }
            }
            if fft && key.is_ok() && self.fft_held(k) {
                if let Some(signal) = last(&state) {
                    return Ok(Some(signal));
                }
            }
            if state.worker.as_ref().is_some_and(Worker::busy) {
                return key.map(|_| last(&state));
            }
        }
        let key = key?;
        let Some(job) = self.math_job(k, key, fft.then_some(settings))? else {
            return Ok(None);
        };
        if job.inputs.iter().any(|(_, w)| w.v.len() > BACKGROUND) {
            let mut state = self.math.state.borrow_mut();
            let _ = state.worker.get_or_insert_with(open_worker).submit(job);
            return Ok(last(&state));
        }
        let signal = compute_job(&job).map(Arc::new);
        let mut state = self.math.state.borrow_mut();
        state.cache[k] = Some((key, signal.clone()));
        if let (true, Ok(s)) = (fft, &signal) {
            state.last_fft[k] = Some((settings, s.clone()));
        }
        signal.map(Some)
    }

    /// The job that computes math channel `k` for `key`, its sources shared, not copied, when it reads every channel
    /// of the frame it shares (`Samples::Frame`); none while a source has no record.
    fn math_job(&self, k: usize, key: u64, fft: Option<u64>) -> Result<Option<Job>, &'static str> {
        let mut inputs = Vec::new();
        for id in self.math_inputs(k)? {
            let Some(w) = self.math_source_record(id, k) else {
                return Ok(None);
            };
            if w.v.is_empty() || !w.dt.is_finite() || w.dt <= 0.0 {
                return Err("Source has no data");
            }
            inputs.push((id, w));
        }
        share_or_copy(&mut inputs);
        let (config, expr) = (self.m.math_ch(k), self.m.math_expr[k].clone());
        Ok(Some(Job { slot: k, key, fft, config, expr, inputs }))
    }

    /// The settings that make math channel `k`'s samples, without the record they are made from, with those of the
    /// earlier math channels it reads: an FFT keeps its last spectrum (`State::last_fft`) only while they stay the same.
    fn math_settings_key(&self, k: usize) -> u64 {
        let mut h = DefaultHasher::new();
        let c = self.m.math_ch(k);
        let lin = (c.lin.0.to_bits(), c.lin.1.to_bits());
        (format!("{:?} {:?}", c.op, c.win), c.a, c.b, c.fc.to_bits(), c.bw.to_bits(), lin, &self.m.math_expr[k])
            .hash(&mut h);
        for id in self.m.math_sources(k) {
            if let Some(j) = self.m.earlier_math(k, id) {
                self.math_settings_key(j).hash(&mut h);
            }
        }
        h.finish()
    }

    /// Whether FFT `k` reads a channel (`Model::math_reads_channel`) and the newest record is min/max pairs between raw
    /// reads of its batch (a deep record, or the live compression, while running): it keeps its last spectrum, as the
    /// measurements and the Spectrum do (deepmeas.rs, compress.rs). An FFT of a reference does not wait for them.
    fn fft_held(&self, k: usize) -> bool {
        if !self.m.math_reads_channel(k) {
            return false;
        }
        let shown = self.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| &*r.frame);
        crate::deepmeas::hold(&self.m, shown) || crate::compress::hold(&self.m, shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn refs() -> Ui {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.run = RunState::Stop;
        ui.last[0] = None;
        for ch in &mut ui.m.ch {
            ch.on = false;
        }
        for (i, t0, dt, v) in
            [(0, -2.0, 1.0, vec![0., 1., 2., 3., 4., 5.]), (1, -1.5, 0.5, vec![0., 1., 2., 3., 4., 5., 6., 7.])]
        {
            ui.refs[i] = Some(RefWave { color: i, label: format!("R{}", i + 1), ..RefWave::test(v, dt, t0) });
        }
        ui.m.math = MathOp::Sub;
        ui.m.math_a = MATH_REF_BASE;
        ui.m.math_b = MATH_REF_BASE + 1;
        ui
    }
    #[test]
    fn reference_math_aligns_physical_time_without_a_live_record() {
        let ui = refs();
        let w = ui.math_record(0).unwrap().unwrap();
        assert_eq!((w.t0, w.dt), (-1.5, 1.0));
        assert_eq!(&w.v[..], &[0.5, -0.5, -1.5, -2.5]);
        let same = ui.math_record(0).unwrap().unwrap();
        assert!(Arc::ptr_eq(&w, &same));
    }
    #[test]
    fn reference_math_sources_picker_chain_formula_and_setup_roundtrip() {
        let mut ui = refs();
        assert!(ui.options(Item::MathA).contains(&"R2".into()));
        ui.select_option(Item::MathA, "R2");
        assert_eq!(ui.m.math_a, MATH_REF_BASE + 1);
        ui.m.math_a = MATH_REF_BASE;
        ui.m.math_select(1);
        ui.m.math = MathOp::Abs;
        ui.m.math_a = NCH;
        assert_eq!(ui.math_wave_of(1), vec![0.5, 0.5, 1.5, 2.5]);
        ui.m.math = MathOp::Expr;
        ui.m.math_expr[1] = "abs(M1)+R1-R2".into();
        assert_eq!(ui.math_wave_of(1), vec![1.0, 0.0, 0.0, 0.0]);
        let loaded = crate::store::parse_setup(&crate::store::setup_text(&ui.m)).unwrap();
        assert_eq!(loaded.math_ch(0).a, MATH_REF_BASE);
        assert_eq!(loaded.math_ch(0).b, MATH_REF_BASE + 1);
        ui.m.math_expr[1] = "M2".into();
        assert_eq!(ui.math_record(1).err(), Some("Math cycle/forward source"));
    }
    #[test]
    fn reference_math_fft_uses_original_interval_and_cache_invalidates_on_reload() {
        let mut ui = refs();
        ui.m.math = MathOp::Fft;
        let original = ui.refs[0].as_ref().unwrap().v.clone();
        ui.refs[0].as_mut().unwrap().v =
            (0..128).map(|i| (i as f32 * std::f32::consts::TAU / 16.0).sin()).collect::<Vec<_>>().into();
        let w = ui.math_record(0).unwrap().unwrap();
        assert!(w.dt > 0.0 && !w.v.is_empty());
        assert!((w.dt - 1.0 / 128.0).abs() < 1e-12);
        ui.refs[0].as_mut().unwrap().v = original;
        ui.m.math = MathOp::Sub;
        let first = ui.math_record(0).unwrap().unwrap();
        ui.refs[1].as_mut().unwrap().t0 = 100.0;
        assert_eq!(ui.math_record(0).err(), Some("Sources do not overlap"));
        assert_eq!(first.v[0], 0.5);
    }
    #[test]
    fn large_reference_math_is_background_cached_and_rejects_stale_settings() {
        let mut ui = refs();
        ui.refs[0].as_mut().unwrap().v = vec![2.0; BACKGROUND + 1].into();
        ui.m.math = MathOp::Lin;
        ui.m.math_lin = (2.0, 1.0);
        assert!(ui.math_record(0).unwrap().is_none());
        ui.m.math_lin = (3.0, 1.0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let w = loop {
            if let Some(w) = ui.math_record(0).unwrap() {
                break w;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        assert_eq!(w.v[0], 7.0);
        let cached = ui.math_record(0).unwrap().unwrap();
        assert!(Arc::ptr_eq(&w, &cached));
        assert_eq!(ui.m.run, RunState::Stop);
    }

    #[test]
    fn oversized_convolution_returns_bounded_error_and_does_not_block_next_math() {
        let mut ui = refs();
        for slot in 0..2 {
            let r = ui.refs[slot].as_mut().unwrap();
            r.t0 = 0.0;
            r.dt = 1.0;
            r.v = vec![2.0; BACKGROUND + 1].into();
        }
        ui.m.math = MathOp::Conv;
        assert!(ui.math_record(0).unwrap().is_none());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match ui.math_record(0) {
                Err(message) => {
                    assert_eq!(message, "Convolution kernel too long; use a shorter reference");
                    break;
                }
                Ok(None) => {
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Ok(Some(_)) => panic!("oversized quadratic work must not run"),
            }
        }
        ui.m.math = MathOp::Lin;
        ui.m.math_lin = (3.0, 1.0);
        let value = loop {
            if let Some(value) = ui.math_record(0).unwrap() {
                break value;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        assert_eq!(value.v.len(), BACKGROUND + 1);
        assert!(value.v.iter().all(|&v| v == 7.0));
    }
    // Break it catches: a math channel over a HiRes record that takes the samples before the average from the
    // retained frame and calls them raw, so its FFT shows bandwidth the averaged record does not hold.
    #[test]
    fn math_over_a_hires_record_takes_the_averaged_points() {
        let mut ui = refs();
        let mut rec = Ui::blank_record();
        rec.dt = 1e-3;
        rec.ch[0] = vec![0.5; 128];
        rec.input = crate::wave::SampleKind::HiRes;
        rec.raw = Some(crate::wave::Raw {
            frame: Arc::new(crate::board::Frame {
                ch: [vec![1.0; 4096], Vec::new(), Vec::new(), Vec::new()],
                dt: 1e-5,
                ..Default::default()
            }),
            i0: 0,
            i1: 4096,
            t0: 0.0,
            conditioned: true,
        });
        ui.last[0] = Some(rec);
        let s = ui.math_source_record(0, 0).unwrap();
        assert_eq!((s.input, s.dt, s.v.len()), (crate::wave::SampleKind::HiRes, 1e-3, 128));
    }

    /// The newest record over a frame of the channels `chs` from channel 1 on (`dt` apart), as the hardware hands it
    /// over.
    fn frame_record(ui: &mut Ui, chs: Vec<Vec<f32>>, dt: f64) -> Arc<crate::board::Frame> {
        let (n, on) = (chs[0].len(), chs.len());
        let mut chs = chs.into_iter();
        let ch = std::array::from_fn(|_| chs.next().unwrap_or_default());
        let frame = Arc::new(crate::board::Frame { ch, dt, ..Default::default() });
        let mut rec = Ui::blank_record();
        rec.dt = dt * n as f64 / 100.0;
        rec.ch[..on].fill(vec![0.0; 100]);
        rec.raw = Some(crate::wave::Raw { frame: Arc::clone(&frame), i0: 0, i1: n, t0: 0.0, conditioned: true });
        ui.last[0] = Some(rec);
        frame
    }

    // Break it catches: the frame loop copies a channel of a 10 M point record into the math job on every step.
    #[test]
    fn math_over_a_deep_record_shares_the_frame_with_its_job() {
        let mut ui = refs();
        let n = 10_000_000;
        let frame = frame_record(&mut ui, vec![vec![1.5; n], vec![0.5; n]], 1e-9);
        (ui.m.math, ui.m.math_a, ui.m.math_b) = (MathOp::Sub, 0, 1);
        let job = ui.math_job(0, ui.math_key(0).unwrap(), None).unwrap().unwrap();
        assert_eq!(job.inputs.len(), 2);
        for (c, (id, w)) in job.inputs.iter().enumerate() {
            assert!(*id == c && matches!(&w.v, Samples::Frame(f, i) if Arc::ptr_eq(f, &frame) && *i == c));
            assert_eq!(w.v.as_ptr(), frame.ch[c].as_ptr(), "the job reads the frame's own samples");
        }
        drop(job);
        assert!(ui.math_record(0).unwrap().is_none(), "computed in the background");
        ui.math.state.borrow_mut().worker.as_mut().unwrap().wait_ready().unwrap();
        let w = ui.math_record(0).unwrap().unwrap();
        assert!(w.v.len() == n && w.v.iter().all(|&v| v == 1.0));
    }

    // Break it catches: a job that reads one, two or three channels of a deep four-channel frame keeps the others alive
    // after a newer record replaced the frame (docs/memory.md): up to the whole 477 MiB frame where copies of its
    // channels hold 119, 238 or 357 MiB.
    #[test]
    fn a_job_shares_the_frame_only_when_it_reads_all_of_it() {
        let n = 1_000_000;
        let (lin, sub, expr) = (MathOp::Lin, MathOp::Sub, MathOp::Expr);
        // channels, operation, formula, logic words, shared, the result (channel c holds c + 0.25)
        for (on, op, formula, la, shared, want) in [
            (4, lin, "", false, false, 0.0),
            (4, sub, "", false, false, -1.0),
            (4, expr, "CH1+CH2+CH3", false, false, 3.75),
            (4, expr, "CH1+CH2+CH3+CH4", false, true, 7.0),
            (2, lin, "", false, false, 0.0),
            (2, sub, "", false, true, -1.0),
            (1, lin, "", false, true, 0.0),
            (1, lin, "", true, false, 0.0),
        ] {
            let mut ui = refs();
            let chs = (0..on).map(|c| vec![c as f32 + 0.25; n]).collect();
            let mut frame = frame_record(&mut ui, chs, 1e-9);
            if la {
                drop(frame);
                let raw = ui.last[0].as_mut().unwrap().raw.as_mut().unwrap();
                let words = Arc::new(vec![0u16; n]);
                Arc::get_mut(&mut raw.frame).unwrap().la = Some(crate::logic::LaRec { words, t0: 0.0, dt: 1e-9 });
                frame = Arc::clone(&raw.frame);
            }
            (ui.m.math, ui.m.math_a, ui.m.math_b, ui.m.math_lin) = (op, 0, 1, (2.0, -0.5));
            ui.m.math_expr[0] = formula.into();
            let at = format!("{on} channels, {op:?} {formula}, logic words {la}");
            let alone = Arc::strong_count(&frame);
            let job = ui.math_job(0, ui.math_key(0).unwrap(), None).unwrap().unwrap();
            for (id, w) in &job.inputs {
                let on_frame = matches!(&w.v, Samples::Frame(f, c) if Arc::ptr_eq(f, &frame) && c == id);
                assert_eq!(on_frame, shared, "{at}");
                assert!(w.v.iter().map(|v| v.to_bits()).eq(frame.ch[*id].iter().map(|v| v.to_bits())), "{at}");
            }
            assert_eq!(Arc::strong_count(&frame) > alone, shared, "{at}: the job holds the frame");
            drop(job);
            assert!(ui.math_record(0).unwrap().is_none(), "computed in the background");
            ui.math.state.borrow_mut().worker.as_mut().unwrap().wait_ready().unwrap();
            let w = ui.math_record(0).unwrap().unwrap();
            assert!(w.v.len() == n && w.v.iter().all(|&v| v == want), "{at}");
        }
    }

    /// Math on the frame's channels gives, bit for bit, what it gave on copies of them.
    #[test]
    fn math_on_the_shared_frame_equals_math_on_a_copy() {
        let mut ui = refs();
        let a: Vec<f32> = (0..4096).map(|i| (i as f32 * 0.05).sin() + 1.2).collect();
        let b: Vec<f32> = (0..4096).map(|i| (i as f32 * 0.02).cos() * 0.5 + 1.0).collect();
        ui.m.math_lin = (2.0, -0.5);
        let ops = [MathOp::Add, MathOp::Sub, MathOp::Mul, MathOp::Div, MathOp::Lin, MathOp::Diff, MathOp::Intg];
        let ops = ops.into_iter().chain([MathOp::Lpf, MathOp::Sqrt, MathOp::Fft, MathOp::Expr]);
        // a frame of just the channels the job reads is shared; one of four channels is not (`shares_frame`)
        for op in ops {
            let reads = if op == MathOp::Expr || op.two_sources() { 2 } else { 1 };
            for on in [reads, 4] {
                let more = (2..4).map(|c| vec![c as f32; 4096]);
                let chs = [a.clone(), b.clone()].into_iter().chain(more).take(on).collect();
                frame_record(&mut ui, chs, 1e-6);
                (ui.m.math, ui.m.math_a, ui.m.math_b) = (op, 0, 1);
                ui.m.math_expr[0] = "2*CH1-CH2".into();
                let shared = ui.math_job(0, 0, None).unwrap().unwrap();
                let on_frame = |w: &Signal| matches!(w.v, Samples::Frame(..));
                let at = format!("{op:?}, {on} channels");
                assert!(
                    shared.inputs.len() == reads && shared.inputs.iter().all(|(_, w)| on_frame(w) == (on == reads)),
                    "{at}"
                );
                let copy = |w: &Signal| Signal { input: w.input, t0: w.t0, dt: w.dt, v: w.v.to_vec().into() };
                let copied = Job {
                    inputs: shared.inputs.iter().map(|(id, w)| (*id, Arc::new(copy(w)))).collect(),
                    expr: shared.expr.clone(),
                    ..shared
                };
                let (x, y) = (compute_job(&shared).unwrap(), compute_job(&copied).unwrap());
                assert_eq!(
                    (x.input, x.t0.to_bits(), x.dt.to_bits()),
                    (y.input, y.t0.to_bits(), y.dt.to_bits()),
                    "{at}"
                );
                assert!(x.v.len() > 1 && x.v.iter().map(|v| v.to_bits()).eq(y.v.iter().map(|v| v.to_bits())), "{at}");
            }
        }
    }

    #[test]
    fn fft_cannot_hide_envelope_provenance_behind_math_or_a_reference() {
        let mut ui = refs();
        ui.refs[0].as_mut().unwrap().input = crate::wave::SampleKind::Envelope;
        assert_eq!(ui.math_record(0).unwrap().unwrap().input, crate::wave::SampleKind::Envelope);
        ui.m.math_select(1);
        ui.m.math = MathOp::Fft;
        ui.m.math_a = NCH;
        assert_eq!(ui.math_record(1).err(), crate::wave::SampleKind::Envelope.timing_problem());
        ui.m.math_a = MATH_REF_BASE;
        assert_eq!(ui.math_record(1).err(), crate::wave::SampleKind::Envelope.timing_problem());
    }
    #[test]
    fn fft_reports_missing_samples_from_channels_and_arithmetic() {
        let mut ui = refs();
        let mut rec = Ui::blank_record();
        rec.dt = 1.0;
        rec.ch[0] = vec![1.0; 128];
        rec.ch[0][64] = f32::NAN;
        ui.last[0] = Some(rec);
        ui.m.ch[0].on = true;
        ui.m.math = MathOp::Fft;
        ui.m.math_a = 0;
        let reason = Some("FFT needs a record without missing samples");
        assert_eq!(ui.math_record(0).err(), reason);

        ui.m.math = MathOp::Div;
        ui.m.math_a = MATH_REF_BASE;
        ui.m.math_b = MATH_REF_BASE + 1;
        ui.m.math_select(1);
        ui.m.math = MathOp::Fft;
        ui.m.math_a = NCH;
        let divisor = ui.refs[1].as_mut().unwrap();
        divisor.v = vec![1.0, 1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0].into();
        assert_eq!(ui.math_record(1).err(), reason);
    }

    /// The FFT's unit: dBV puts +20 dBV on the top line at 10 dB/div; Vrms starts over at the source's V/div with 0 Vrms
    /// on the bottom line, and back again. Setting the unit it has changes nothing (a setup's scale stays).
    #[test]
    fn the_fft_unit_starts_its_vertical_scale_over() {
        let mut ui = refs();
        (ui.m.math, ui.m.math_a) = (MathOp::Fft, MATH_REF_BASE);
        assert_eq!(Ui::fft_vertical(&ui.m.math_ch(0)), (10.0, -20.0, "dBV"));
        ui.refs[0].as_mut().unwrap().vpd = 0.2;
        ui.math_fit_tick();
        ui.m.math_offset = 1.5;
        ui.m.fft_put_unit(true);
        ui.math_fit_tick();
        let (step, centre, unit) = Ui::fft_vertical(&ui.m.math_ch(0));
        assert!(ui.m.math_offset == 0.0 && (step - 0.2).abs() < 1e-6 && (centre - 0.8).abs() < 1e-5 && unit == "Vrms");
        ui.m.math_scale = 5;
        ui.m.fft_put_unit(true);
        assert_eq!(ui.m.math_scale, 5);
        ui.m.fft_put_unit(false);
        ui.math_fit_tick();
        assert_eq!((ui.m.math_scale, ui.m.fft_vrms), (3, false));
        // a unit and a scale in one step (`:FFT:UNIT VRMS;:FFT:SCAL ...`): the scale set stays, also one on the step
        // the unit started from (1 V/div, review of #746)
        ui.m.fft_put_unit(true);
        let start = ui.m.math_scale;
        ui.adjust(Item::MathScale, 0);
        ui.math_fit_tick();
        assert_eq!(ui.m.math_scale, start);
    }

    /// The FFT labels the axes of a window of its own always, and of a shared one while its menu is open.
    #[test]
    fn an_fft_gives_the_axes_in_its_own_window_or_with_its_menu_open() {
        let mut ui = refs();
        (ui.m.math, ui.m.math_a) = (MathOp::Fft, MATH_REF_BASE);
        assert_eq!(ui.fft_axis(), Some(0), "no channel in the window");
        ui.m.ch[0].on = true;
        assert_eq!(ui.fft_axis(), None, "a channel shares the window");
        ui.open_menu(MenuId::Math);
        assert_eq!(ui.fft_axis(), Some(0), "the FFT's menu is open");
        ui.m.math = MathOp::Sub;
        assert_eq!(ui.fft_axis(), None, "not an FFT");
    }

    /// Running on the live compression, a record of min/max pairs comes between the raw ones: the FFT keeps showing the
    /// spectrum of the last raw record instead of failing on the pairs (it blinked or vanished at 1 M points and more).
    #[test]
    fn an_fft_keeps_its_last_spectrum_over_records_of_pairs() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.run = RunState::Run;
        (ui.m.math, ui.m.math_a) = (MathOp::Fft, 0);
        for (c, ch) in ui.m.ch.iter_mut().enumerate() {
            ch.on = c == 0;
        }
        let n = 4096;
        let frame = |seq: u64, envelope: bool| {
            Arc::new(crate::board::Frame {
                seq,
                dt: 1e-6,
                pre: n / 2,
                envelope,
                ch: [(0..n).map(|i| (i as f32 * 0.3).sin()).collect(), Vec::new(), Vec::new(), Vec::new()],
                acq: (1e6, 1_000_000),
                ..Default::default()
            })
        };
        let record = |ui: &Ui, f: &Arc<crate::board::Frame>| {
            crate::wave::to_record(f, &ui.m, 3600, n as f64 * 1e-6, -(n as f64) * 0.5e-6)
        };
        ui.last[0] = Some(record(&ui, &frame(1, false)));
        let raw = ui.math_record(0).unwrap().expect("a spectrum of the raw record");
        ui.last[0] = Some(record(&ui, &frame(2, true)));
        let held = ui.math_record(0).unwrap().expect("the last spectrum over the pairs");
        assert!(Arc::ptr_eq(&raw, &held));
        ui.m.run = RunState::Stop;
        assert!(ui.math_record(0).is_err(), "stopped on pairs: no raw record is coming");
        // review of #745: the source switched off is no reason to hold the old spectrum
        (ui.m.run, ui.m.ch[0].on, ui.m.ch[1].on) = (RunState::Run, false, true);
        ui.last[0] = Some(record(&ui, &frame(3, true)));
        assert!(ui.math_record(0).is_err(), "CH1 off: no spectrum, not the old one");
        // an FFT of a reference does not wait for the channel's raw records
        ui.m.ch[0].on = true;
        ui.refs[0] = Some(RefWave {
            v: (0..64).map(|i| i as f32).collect::<Vec<_>>().into(),
            ..RefWave::test(vec![], 1e-3, 0.0)
        });
        ui.m.math_a = MATH_REF_BASE;
        let w = ui.math_record(0).unwrap().expect("the reference's spectrum");
        assert!((w.dt - 1.0 / 0.064).abs() < 1e-9, "computed from the reference, not held: {}", w.dt);
    }

    /// Review of #745: an FFT of a math channel that reads a channel asks for raw deep records too.
    #[test]
    fn an_fft_of_a_math_channel_of_channels_needs_raw_records() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.math, ui.m.math_a, ui.m.math_b) = (MathOp::Sub, 0, 1);
        ui.m.math_select(1);
        (ui.m.math, ui.m.math_a) = (MathOp::Fft, NCH);
        for on in [true, false] {
            for ch in &mut ui.m.ch {
                ch.on = on;
            }
            assert_eq!(ui.m.fft_needs_raw(), on);
        }
    }

    /// A large FFT is computed in the background, and a new record comes in before it is done (1 M points at 13
    /// records a second): the spectrum of the record before is shown, not nothing (the FFT vanished at 1 M points).
    #[test]
    fn a_large_fft_shows_the_spectrum_of_the_record_before() {
        let mut ui = refs();
        (ui.m.math, ui.m.math_a, ui.m.ch[0].on) = (MathOp::Fft, 0, true);
        let record = |ui: &mut Ui| {
            let mut rec = Ui::blank_record();
            rec.dt = 1e-6;
            rec.ch[0] = (0..BACKGROUND + 1).map(|i| (i as f32 * 0.3).sin()).collect();
            ui.last[0] = Some(rec);
            ui.counts.wfm_total += 1;
        };
        record(&mut ui);
        assert!(ui.math_record(0).unwrap().is_none(), "the first one is computing");
        // the first spectrum is done; a newer record has come in meanwhile (`wait_ready` keeps the answer unread)
        ui.math.state.borrow_mut().worker.as_mut().unwrap().wait_ready().unwrap();
        record(&mut ui);
        assert!(ui.math_record(0).unwrap().is_some(), "the spectrum of the record before, while the new one computes");
    }

    /// Review of #746: the last spectrum of an FFT of a math channel is kept only while that channel's settings stay
    /// the same too.
    #[test]
    fn an_fft_of_a_math_channel_follows_that_channels_settings() {
        let mut ui = refs();
        (ui.m.math, ui.m.math_a) = (MathOp::Abs, MATH_REF_BASE);
        ui.m.math_select(1);
        (ui.m.math, ui.m.math_a) = (MathOp::Fft, NCH);
        let before = ui.math_settings_key(1);
        ui.m.math_select(0);
        ui.m.math = MathOp::Sqrt;
        assert_ne!(ui.math_settings_key(1), before);
    }
}
