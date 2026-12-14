// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded catalog jobs over immutable sources; no waveform DSP on the render thread.
use super::*;
use crate::ui::worker::Worker;
use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
};

type Row = (u16, WaveId, WaveId, WaveId, WaveId);
const MAX_POINTS: usize = 32_000_000;
const MAX_ALIGNED_BYTES: usize = 256 << 20;
const MAX_SMALL_COPY: usize = 262_144;
/// The module of a measurement: what is computed together and cached under one key.
fn module_of(c: Cat) -> usize {
    measures::find(c.id).map_or(0, |x| x.0)
}
#[derive(Clone, PartialEq, Eq, Debug)]
struct SourceKey {
    id: WaveId,
    version: u64,
    lo: usize,
    hi: usize,
    len: usize,
    t0: u64,
    dt: u64,
    capture: u64,
    conditioning: (u8, bool, usize, u8),
}
#[derive(Clone, PartialEq, Eq, Debug)]
struct Key {
    module: usize,
    sources: Vec<SourceKey>,
    roles: Vec<WaveId>,
    settings: Vec<u64>,
    epoch: u64,
    full: bool,
}
#[derive(Clone)]
enum Samples {
    Reference(Arc<Vec<f32>>),
    Native(Arc<crate::board::Frame>, usize),
    Small(Arc<Vec<f32>>),
}
impl Samples {
    fn values(&self) -> &[f32] {
        match self {
            Self::Reference(v) | Self::Small(v) => v,
            Self::Native(f, c) => &f.ch[*c],
        }
    }
}
#[derive(Clone)]
struct Input {
    id: WaveId,
    samples: Samples,
    lo: usize,
    hi: usize,
    t0: f64,
    dt: f64,
}
impl Input {
    fn start(&self) -> f64 {
        self.t0 + self.lo as f64 * self.dt
    }
    fn end(&self) -> f64 {
        self.t0 + (self.hi - 1) as f64 * self.dt
    }
}
enum Owner {
    Reference(Weak<Vec<f32>>),
    Native(Weak<crate::board::Frame>),
    Small(usize, u64, u64),
}
struct Version {
    id: WaveId,
    owner: Owner,
    version: u64,
}
impl Owner {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Reference(a), Self::Reference(b)) => Weak::ptr_eq(a, b),
            (Self::Native(a), Self::Native(b)) => Weak::ptr_eq(a, b),
            (Self::Small(a, ac, ag), Self::Small(b, bc, bg)) => a == b && ac == bc && ag == bg,
            _ => false,
        }
    }
}
#[derive(Clone)]
struct Job {
    key: Key,
    row: Row,
    inputs: Vec<Input>,
    model: Arc<Model>,
    cached: Option<Result<Batch, &'static str>>,
    capture: u64,
    stats_epoch: u64,
}
#[derive(Clone)]
struct Batch {
    values: Vec<(u16, f64)>,
    quality: &'static str,
}
impl std::ops::Deref for Batch {
    type Target = [(u16, f64)];
    fn deref(&self) -> &Self::Target {
        &self.values
    }
}
struct Finished {
    key: Key,
    result: Result<Batch, &'static str>,
    capture: u64,
    stats_epoch: u64,
}
impl Job {
    fn finish(mut self) -> Finished {
        let result = self.cached.take().unwrap_or_else(|| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compute(&self)))
                .unwrap_or(Err("Catalog analysis failed"))
        });
        Finished { key: self.key, result, capture: self.capture, stats_epoch: self.stats_epoch }
    }
}
fn open_worker() -> Worker<Job, Finished> {
    Worker::spawn("catalog-measurements", Job::finish).expect("start catalog worker")
}
#[derive(Default)]
pub(in crate::ui) struct State {
    versions: Vec<Version>,
    next_version: u64,
    cache: VecDeque<Finished>,
    pending: VecDeque<(Key, Row)>,
    worker: Option<Worker<Job, Finished>>,
    submitted: usize,
    prefer_pending: bool,
    stats_epoch: u64,
    sampled_capture: u64,
    stats: Vec<Job>,
    #[cfg(test)]
    stats_model_clones: usize,
    small: Vec<Small>,
}

/// A wave kept for the small measurements: (wave, pointer, frame count, statistics epoch, samples).
type Small = (WaveId, usize, u64, u64, Arc<Vec<f32>>);
pub(in crate::ui) struct Reading {
    pub value: f64,
    pub computing: bool,
    pub reason: Option<&'static str>,
    pub quality: &'static str,
}
impl State {
    fn version(&mut self, id: WaveId, owner: Owner) -> u64 {
        if let Some(old) = self.versions.iter().find(|old| old.id == id && old.owner.same(&owner)) {
            return old.version;
        }
        self.next_version = self.next_version.checked_add(1).expect("catalog source version exhausted");
        self.versions.retain(|old| old.id != id);
        self.versions.push(Version { id, owner, version: self.next_version });
        self.next_version
    }
    fn submit(&mut self, mut job: Job, statistics: bool) {
        job.cached = self.cache.iter().find(|old| old.key == job.key).map(|old| old.result.clone());
        if self.worker.get_or_insert_with(open_worker).submit(job).is_ok() {
            self.submitted += 1;
            self.prefer_pending = statistics;
        }
    }

    fn put(&mut self, answer: Finished) {
        self.cache.retain(|old| old.key != answer.key);
        self.cache.push_front(answer);
        self.cache.truncate(tools::MEAS_MAX);
    }
}
fn settings(m: &Model, module: usize) -> Vec<u64> {
    let mut v = vec![];
    measures::get(module).settings(m, &mut v);
    v
}
fn role_ids(c: Cat, row: [WaveId; 4], m: &Model) -> Result<Vec<WaveId>, &'static str> {
    let mut ids = catalog_roles(c).iter().map(|&r| row[r]).collect::<Vec<_>>();
    measures::get(module_of(c)).sources(c.id, row, m, &mut ids)?;
    if ids.is_empty() {
        return Err("Catalog source roles missing");
    }
    Ok(ids)
}
impl Ui {
    fn catalog_input(&self, id: WaveId, state: &mut State) -> Result<(Input, SourceKey), &'static str> {
        let (samples, len, t0, dt, owner, capture, conditioning) = match id {
            WaveId::Ref(slot) => {
                let r = self.refs.get(slot).and_then(Option::as_ref).ok_or("Reference source empty")?;
                let revision =
                    if self.session_is_sim && self.m.sim_slot == slot { self.replay.sim_revision } else { 0 };
                (
                    Samples::Reference(Arc::clone(&r.v)),
                    r.v.len(),
                    self.source_time_origin(id, r.t0),
                    r.dt,
                    Owner::Reference(Arc::downgrade(&r.v)),
                    revision,
                    (0, false, 0, 0),
                )
            }
            WaveId::Ch(c) => {
                if c >= n_ch() || !self.m.ch[c].on {
                    return Err("Channel source is off");
                }
                let record = self.last[0].as_ref().ok_or("No acquired record")?;
                let config = &self.m.ch[c];
                let conditioning = (config.coupling as u8, config.invert, config.bw, self.m.acq as u8);
                if let Some(raw) = record.raw.as_ref().filter(|raw| {
                    record.input != crate::wave::SampleKind::HiRes && !raw.frame.envelope && raw.frame.ch[c].len() >= 2
                }) {
                    (
                        Samples::Native(Arc::clone(&raw.frame), c),
                        raw.frame.ch[c].len(),
                        self.source_time_origin(id, raw.t0 - raw.i0 as f64 * raw.frame.dt),
                        raw.frame.dt,
                        Owner::Native(Arc::downgrade(&raw.frame)),
                        raw.frame.seq,
                        conditioning,
                    )
                } else {
                    let values = &record.ch[c];
                    if values.len() > MAX_SMALL_COPY {
                        return Err("Large processed channel needs an immutable captured record");
                    }
                    // Processed fallback is bounded to 1MiB. A Clear/reset generation is part
                    // of both owner and snapshot identities because capture numbers can restart.
                    // Native long records never enter this copy path.
                    (
                        {
                            let pointer = values.as_ptr() as usize;
                            let kept = state.small.iter().find(|(id, p, capture, generation, _)| {
                                *id == WaveId::Ch(c)
                                    && *p == pointer
                                    && *capture == self.counts.records
                                    && *generation == state.stats_epoch
                            });
                            let small = match kept {
                                Some(entry) => Arc::clone(&entry.4),
                                None => {
                                    let copy = Arc::new(values.clone());
                                    state.small.retain(|(id, _, _, _, _)| *id != WaveId::Ch(c));
                                    state.small.push((
                                        WaveId::Ch(c),
                                        pointer,
                                        self.counts.records,
                                        state.stats_epoch,
                                        Arc::clone(&copy),
                                    ));
                                    copy
                                }
                            };
                            Samples::Small(small)
                        },
                        values.len(),
                        self.source_time_origin(id, record.t0),
                        record.dt,
                        Owner::Small(values.as_ptr() as usize, self.counts.records, state.stats_epoch),
                        self.counts.records,
                        conditioning,
                    )
                }
            }
        };
        if !(2..=MAX_POINTS).contains(&len) || !t0.is_finite() || !dt.is_finite() || dt <= 0.0 {
            return Err("Invalid waveform source");
        }
        let (lo, hi) = self.measurement_bounds(len, t0, dt);
        if hi < lo + 2 {
            return Err("No samples in measurement gate");
        }
        let version = state.version(id, owner);
        Ok((
            Input { id, samples, lo, hi, t0, dt },
            SourceKey { id, version, lo, hi, len, t0: t0.to_bits(), dt: dt.to_bits(), capture, conditioning },
        ))
    }
    fn catalog_snapshot(&self, c: Cat, row: [WaveId; 4]) -> Result<(Key, Vec<Input>), &'static str> {
        if c.kind != Kind::Module {
            return Err("Catalog entry uses a legacy measurement");
        }
        let roles = role_ids(c, row, &self.m)?;
        let mut state = self.azr.catalog_measurements.borrow_mut();
        let mut inputs = Vec::new();
        let mut keys = Vec::new();
        for &id in &roles {
            if inputs.iter().any(|input: &Input| input.id == id) {
                continue;
            }
            let (input, key) = self.catalog_input(id, &mut state)?;
            inputs.push(input);
            keys.push(key);
        }
        Ok((
            Key {
                module: module_of(c),
                sources: keys,
                roles,
                settings: settings(&self.m, module_of(c)),
                epoch: self.workflow_epoch,
                full: self.m.meas_full_record,
            },
            inputs,
        ))
    }
    pub(in crate::ui) fn catalog_reading(&self, c: Cat, row: [WaveId; 4]) -> Reading {
        let module = measures::get(module_of(c));
        let quality = module.pending_quality(c.id);
        let (key, inputs) = match self.catalog_snapshot(c, row) {
            Ok(value) => value,
            Err(reason) => return Reading { value: f64::NAN, computing: false, reason: Some(reason), quality },
        };
        let mut state = self.azr.catalog_measurements.borrow_mut();
        if let Some(answer) = state.cache.iter().find(|answer| answer.key == key) {
            return match &answer.result {
                Ok(values) => {
                    let value = values.iter().find(|(id, _)| *id == c.id).map_or(f64::NAN, |(_, v)| *v);
                    Reading {
                        value,
                        computing: false,
                        reason: if !value.is_finite() { module.missing_reason(c.id) } else { None },
                        quality: values.quality,
                    }
                }
                Err(reason) => Reading { value: f64::NAN, computing: false, reason: Some(*reason), quality },
            };
        }
        let tuple = (c.id, row[0], row[1], row[2], row[3]);
        if !state.pending.iter().any(|(old, _)| *old == key) {
            state.pending.push_back((key.clone(), tuple));
            while state.pending.len() > tools::MEAS_MAX {
                state.pending.pop_front();
            }
        }
        self.submit_catalog_job(&mut state, key, tuple, inputs);
        Reading { value: f64::NAN, computing: true, reason: None, quality }
    }
    fn submit_catalog_job(&self, state: &mut State, key: Key, tuple: Row, inputs: Vec<Input>) {
        if !state.worker.as_ref().is_some_and(Worker::busy) {
            state.submit(
                Job {
                    row: tuple,
                    inputs,
                    model: state
                        .stats
                        .iter()
                        .find(|job| job.key == key)
                        .map_or_else(|| Arc::new(self.m.clone()), |job| job.model.clone()),
                    key,
                    cached: None,
                    capture: state.sampled_capture,
                    stats_epoch: state.stats_epoch,
                },
                false,
            );
        }
    }
    pub(in crate::ui) fn catalog_measurement_busy(&self) -> bool {
        if !self.azr.catalog_measurements.borrow().stats.is_empty() {
            return true;
        }
        let pending = self.azr.catalog_measurements.borrow().pending.iter().map(|(_, r)| *r).collect::<Vec<_>>();
        pending
            .iter()
            .any(|&(id, a, b, c, d)| cat_from(id).is_some_and(|cat| self.catalog_snapshot(cat, [a, b, c, d]).is_ok()))
    }
    /// Admit the newest genuine delivery selected by the record loop.
    pub(in crate::ui) fn start_catalog_statistics(&mut self) {
        let capture = self.counts.records;
        {
            let mut state = self.azr.catalog_measurements.borrow_mut();
            state.stats.clear();
            state.sampled_capture = capture;
        }
        if self.record_mode() {
            return;
        }
        for i in 0..self.m.cat.len().min(tools::MEAS_MAX) {
            let row @ (id, a, b, c, d) = self.m.cat[i];
            if self.m.cat[..i].contains(&row) {
                continue;
            }
            let Some(cat) = cat_from(id) else { continue };
            let Ok((key, inputs)) = self.catalog_snapshot(cat, [a, b, c, d]) else { continue };
            let mut state = self.azr.catalog_measurements.borrow_mut();
            if let Some(answer) = state.cache.iter().find(|answer| answer.key == key) {
                if let Some(&(_, value)) =
                    answer.result.as_ref().ok().and_then(|batch| batch.iter().find(|v| v.0 == id))
                {
                    drop(state);
                    self.accept_catalog_stat(row, value);
                }
                continue;
            }
            let model = if let Some(job) = state.stats.first() {
                Arc::clone(&job.model)
            } else {
                #[cfg(test)]
                {
                    state.stats_model_clones += 1;
                }
                Arc::new(self.m.clone())
            };
            let stats_epoch = state.stats_epoch;
            state.stats.push(Job { row, capture, key, inputs, model, stats_epoch, cached: None });
        }
    }
    /// The epoch of the measurement statistics: one on at each clear of them (`clear_measurement_statistics` resets
    /// the catalog's with the others), for the deposit workers' statistics too (`drawpipe::Pipe::set_statistics`).
    pub(in crate::ui) fn statistics_epoch(&self) -> u64 {
        self.azr.catalog_measurements.borrow().stats_epoch
    }
    pub(in crate::ui) fn reset_catalog_statistics(&self) {
        let mut state = self.azr.catalog_measurements.borrow_mut();
        state.stats.clear();
        state.sampled_capture = 0;
        state.stats_epoch = state.stats_epoch.checked_add(1).expect("catalog statistics generation exhausted");
        // the workers learn the new epoch at the clear itself: batches fed before the next merge belong to it
        if let Some(p) = crate::drawpipe::pipe() {
            p.set_statistics(state.stats_epoch);
        }
    }
    pub(in crate::ui) fn poll_catalog_measurements(&mut self) {
        let finished = {
            let mut state = self.azr.catalog_measurements.borrow_mut();
            state.worker.as_mut().and_then(|worker| worker.poll().ok())
        };
        let mut changed = false;
        if let Some(answer) = finished {
            let current = self.m.cat.iter().any(|&(id, a, b, c, d)| {
                cat_from(id)
                    .is_some_and(|cat| self.catalog_snapshot(cat, [a, b, c, d]).is_ok_and(|(key, _)| key == answer.key))
            });
            let mut accepted = Vec::new();
            {
                let mut state = self.azr.catalog_measurements.borrow_mut();
                state.pending.retain(|(key, _)| *key != answer.key);
                if (answer.capture, answer.stats_epoch) == (state.sampled_capture, state.stats_epoch) {
                    state.stats.retain(|job| {
                        if job.key != answer.key {
                            return true;
                        }
                        let row = job.row;
                        if let Ok(values) = &answer.result {
                            if let Some((_, value)) = values.iter().find(|(id, _)| *id == row.0) {
                                accepted.push((row, *value));
                            }
                        }
                        false
                    });
                }
                if current {
                    state.put(answer);
                    changed = true;
                }
            }
            for (row, value) in accepted {
                self.accept_catalog_stat(row, value);
            }
        }
        let pending = self.azr.catalog_measurements.borrow().pending.iter().map(|(_, row)| *row).collect::<Vec<_>>();
        for row @ (id, a, b, c, d) in pending {
            let current =
                cat_from(id).and_then(|cat| self.catalog_snapshot(cat, [a, b, c, d]).ok().map(|(key, _)| key));
            let mut state = self.azr.catalog_measurements.borrow_mut();
            state.pending.retain(|(key, stored)| *stored != row || Some(key) == current.as_ref());
        }
        // Captures replace the statistics list, so always admitting its first job can strand an
        // unchanged display key forever. Alternate successful admissions while both queues have
        // work. A stable pending key gets a turn within two admissions per FIFO position,
        // independent of capture replacement. Statistics also get at least every other turn.
        {
            let mut state = self.azr.catalog_measurements.borrow_mut();
            if !state.worker.as_ref().is_some_and(Worker::busy) && (!state.prefer_pending || state.pending.is_empty()) {
                if let Some(job) = state.stats.first().cloned() {
                    state.submit(job, true);
                }
            }
        }
        let next = self.azr.catalog_measurements.borrow().pending.front().cloned();
        if let Some((_, (id, a, b, c, d))) = next {
            if let Some(cat) = cat_from(id) {
                if let Ok((key, inputs)) = self.catalog_snapshot(cat, [a, b, c, d]) {
                    self.submit_catalog_job(
                        &mut self.azr.catalog_measurements.borrow_mut(),
                        key,
                        (id, a, b, c, d),
                        inputs,
                    );
                }
            }
        }
        // the phosphor maps stay (`poll_reference_measurements`)
        if changed {
            self.finish_deferred_capture_statistics();
        }
    }
}
fn snap(x: f64) -> f64 {
    if (x - x.round()).abs() < 1e-7 {
        x.round()
    } else {
        x
    }
}
#[derive(Debug)]
struct Aligned {
    dt: f64,
    t0: f64,
    inputs: Vec<(WaveId, Vec<f32>)>,
}
fn align_inputs(inputs: &[Input]) -> Result<Aligned, &'static str> {
    let slow = inputs.iter().max_by(|a, b| a.dt.total_cmp(&b.dt)).ok_or("No source roles")?;
    let start = inputs.iter().map(Input::start).fold(f64::NEG_INFINITY, f64::max);
    let end = inputs.iter().map(Input::end).fold(f64::INFINITY, f64::min);
    let dt = slow.dt;
    let first = snap((start - slow.t0) / dt).ceil();
    let last = snap((end - slow.t0) / dt).floor();
    if !first.is_finite() || !last.is_finite() || last - first < 1.0 {
        return Err("Catalog sources do not overlap");
    }
    let n = (last - first + 1.0) as usize;
    if n > MAX_POINTS
        || n.checked_mul(inputs.len()).and_then(|n| n.checked_mul(4)).is_none_or(|bytes| bytes > MAX_ALIGNED_BYTES)
    {
        return Err("Catalog alignment exceeds memory bound; shorten measurement gate");
    }
    let t0 = slow.t0 + first * dt;
    let mut out = Vec::new();
    for input in inputs {
        let values = input.samples.values();
        let mut data = Vec::with_capacity(n);
        for i in 0..n {
            let x = snap((t0 + i as f64 * dt - input.t0) / input.dt);
            if x < input.lo as f64 || x > (input.hi - 1) as f64 {
                return Err("Source outside common physical interval");
            }
            let k = x.floor() as usize;
            let fraction = (x - k as f64) as f32;
            let value = if fraction == 0.0 { values[k] } else { values[k] + (values[k + 1] - values[k]) * fraction };
            data.push(value);
        }
        out.push((input.id, data));
    }
    Ok(Aligned { dt, t0, inputs: out })
}
/// A job on the worker: the module computes every measurement of the row's that reads the same roles.
fn compute(job: &Job) -> Result<Batch, &'static str> {
    let aligned = align_inputs(&job.inputs)?;
    let (id, a, b, c, d) = job.row;
    let asked = cat_from(id).ok_or("Unknown catalog measurement")?;
    let module = measures::get(job.key.module);
    let ids: Vec<u16> =
        module.defs().iter().filter(|x| x.kind == Kind::Module && x.roles == asked.roles).map(|x| x.id).collect();
    let ctx =
        measures::Ctx { model: &job.model, t0: aligned.t0, dt: aligned.dt, row: [a, b, c, d], waves: &aligned.inputs };
    let out = module.compute(&ctx, &ids);
    Ok(Batch { values: out.values, quality: out.quality })
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    fn input(id: usize, t0: f64, dt: f64, v: Vec<f32>) -> Input {
        let hi = v.len();
        Input { id: WaveId::Ref(id), samples: Samples::Reference(Arc::new(v)), lo: 0, hi, t0, dt }
    }
    fn fixture() -> Ui {
        let mut ui = Ui::new(Source::Demo { t: 0.0 });
        ui.m.run = RunState::Stop;
        ui.m.ch.iter_mut().for_each(|c| c.on = false);
        ui.m.meas.clear();
        ui.m.meas2.clear();
        ui.m.cat.clear();
        ui.m.meas_full_record = true;
        ui
    }
    #[test]
    fn catalog_keeps_hires_samples_after_a_mode_change() {
        let mut ui = fixture();
        ui.m.ch[0].on = true;
        let mut rec = Ui::blank_record();
        rec.input = crate::wave::SampleKind::HiRes;
        rec.dt = 1e-3;
        rec.ch[0] = vec![0.5; 128];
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
        for mode in [AcqMode::HiRes, AcqMode::Normal] {
            ui.m.acq = mode;
            let (input, _) = ui.catalog_input(WaveId::Ch(0), &mut State::default()).unwrap();
            assert_eq!(input.dt, 1e-3);
            assert_eq!(input.samples.values(), &[0.5; 128]);
        }
    }

    fn put(ui: &mut Ui, r: usize, v: Vec<f32>, t0: f64, dt: f64) {
        ui.refs[r] = Some(RefWave {
            input: Default::default(),
            src: 0,
            color: r,
            label: String::new(),
            t0,
            dt,
            v: v.into(),
            vpd: 1.0,
            offset: 0.0,
            on: true,
        });
    }
    fn row(c: Cat) -> Row {
        (c.id, WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3))
    }
    fn wait(ui: &mut Ui, c: Cat) -> Reading {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            ui.poll_catalog_measurements();
            let r = ui.catalog_reading(c, [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)]);
            if !r.computing {
                return r;
            }
            assert!(Instant::now() < end, "catalog never completed");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    #[test]
    fn alignment_uses_common_intersection_slowest_grid_and_subsample_origins() {
        let a = input(0, -2.0, 1.0, vec![0., 1., 2., 3., 4., 5.]);
        let b = input(1, -1.5, 0.5, vec![0., 1., 2., 3., 4., 5., 6., 7.]);
        let v = align_inputs(&[a, b]).unwrap();
        assert_eq!((v.t0, v.dt), (-1.0, 1.0));
        assert_eq!(v.inputs[0].1, [1., 2., 3., 4.]);
        assert_eq!(v.inputs[1].1, [1., 3., 5., 7.]);
        assert!(align_inputs(&[input(0, 0., 1., vec![0., 1.]), input(1, 10., 1., vec![0., 1.])])
            .unwrap_err()
            .contains("overlap"));
    }
    #[test]
    fn gate_and_fourth_probe_join_all_dpt_roles_before_alignment() {
        let mut ui = fixture();
        for r in 0..4 {
            put(&mut ui, r, vec![1.; if r == 2 { 4 } else { 20 }], if r == 2 { 5.0 } else { 0.0 }, 1.0);
        }
        ui.m.dpt_4th = DptFourth::Gate;
        ui.m.dpt_4ch = WaveId::Ref(3);
        let (_, inputs) = ui
            .catalog_snapshot(
                tile(measures::double_pulse::VPEAK),
                [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)],
            )
            .unwrap();
        assert_eq!(inputs.len(), 4);
        let aligned = align_inputs(&inputs).unwrap();
        assert_eq!((aligned.t0, aligned.dt, aligned.inputs[0].1.len()), (5.0, 1.0, 4));
        ui.refs[3].as_mut().unwrap().t0 = 20.0;
        let (_, inputs) = ui
            .catalog_snapshot(
                tile(measures::double_pulse::VPEAK),
                [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)],
            )
            .unwrap();
        assert!(align_inputs(&inputs).is_err());
    }
    #[test]
    fn families_queue_once_share_immutable_data_and_never_count_stopped_reads() {
        let mut ui = fixture();
        put(&mut ui, 0, (0..400_000).map(|i| if i % 40 < 20 { -0.5 } else { 0.5 }).collect(), 0.0, 1e-9);
        ui.m.cat = vec![row(tile(measures::jitter::EYE_HEIGHT)), row(tile(measures::jitter::TIE))];
        for _ in 0..100 {
            let _ = ui.cat_row(
                row(tile(measures::jitter::EYE_HEIGHT)).0,
                row(tile(measures::jitter::EYE_HEIGHT)).1,
                row(tile(measures::jitter::EYE_HEIGHT)).2,
                row(tile(measures::jitter::EYE_HEIGHT)).3,
                row(tile(measures::jitter::EYE_HEIGHT)).4,
            );
            let _ = ui.cat_row(
                row(tile(measures::jitter::TIE)).0,
                row(tile(measures::jitter::TIE)).1,
                row(tile(measures::jitter::TIE)).2,
                row(tile(measures::jitter::TIE)).3,
                row(tile(measures::jitter::TIE)).4,
            );
        }
        assert_eq!(ui.azr.catalog_measurements.borrow().submitted, 1, "100 reads queue one job");
        assert!(Arc::strong_count(&ui.refs[0].as_ref().unwrap().v) >= 2, "worker must hold the same immutable source");
        let height = wait(&mut ui, tile(measures::jitter::EYE_HEIGHT));
        assert!(height.value.is_finite());
        assert!(height.quality.contains("NRZ"));
        assert!(wait(&mut ui, tile(measures::jitter::TIE)).value.is_finite());
        assert_eq!(ui.azr.catalog_measurements.borrow().submitted, 1);
        assert_eq!((ui.counts.wfm_total, ui.replay.captures, ui.m.run), (0, 0, RunState::Stop));
        assert!(ui.measurement_statistics_snapshot_for_test().iter().all(|(n, _)| *n == 0));
        ui.m.delay = 100.;
        assert!(
            !ui.catalog_reading(
                tile(measures::jitter::TIE),
                [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)]
            )
            .computing
        );
        assert_eq!(ui.azr.catalog_measurements.borrow().submitted, 1);
    }
    #[test]
    fn replacing_unsampled_interior_data_discards_old_answer_and_has_unique_owner_version() {
        let mut ui = fixture();
        put(&mut ui, 0, vec![0.; 400_000], 0.0, 1e-9);
        ui.m.cat = vec![row(tile(measures::power::RIPPLE))];
        assert!(
            ui.catalog_reading(
                tile(measures::power::RIPPLE),
                [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)]
            )
            .computing
        );
        let old = ui
            .catalog_snapshot(
                tile(measures::power::RIPPLE),
                [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)],
            )
            .unwrap()
            .0;
        Arc::make_mut(&mut ui.refs[0].as_mut().unwrap().v)[123_456] = 7.;
        let new = ui
            .catalog_snapshot(
                tile(measures::power::RIPPLE),
                [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)],
            )
            .unwrap()
            .0;
        assert_ne!(old, new);
        let reading = wait(&mut ui, tile(measures::power::RIPPLE));
        assert_eq!(reading.value, 7.);
        assert!(ui.azr.catalog_measurements.borrow().cache.iter().all(|entry| entry.key != old));
        // No full source owner is held by the compact result cache. A retained Weak
        // still forces make_mut to disassociate and receive a new monotonic ID.
        Arc::make_mut(&mut ui.refs[0].as_mut().unwrap().v)[123_457] = 9.;
        let newest = ui
            .catalog_snapshot(
                tile(measures::power::RIPPLE),
                [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)],
            )
            .unwrap()
            .0;
        assert_ne!(newest, new);
        assert_eq!(wait(&mut ui, tile(measures::power::RIPPLE)).value, 9.);
        assert_eq!(ui.counts.wfm_total, 0);
    }
    #[test]
    fn screen_pan_changes_physical_key_full_pan_and_unused_roles_do_not() {
        let mut ui = fixture();
        put(&mut ui, 0, vec![0.; 10_000], -5e-6, 1e-9);
        let ids = [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)];
        let full = ui.catalog_snapshot(tile(measures::power::RIPPLE), ids).unwrap().0;
        ui.m.delay = 1e-6;
        assert_eq!(ui.catalog_snapshot(tile(measures::power::RIPPLE), ids).unwrap().0, full);
        ui.m.meas_full_record = false;
        ui.m.tscale = tscales().iter().position(|&v| (v - 100e-9).abs() < 1e-14).unwrap();
        ui.m.delay = 0.;
        let screen = ui.catalog_snapshot(tile(measures::power::RIPPLE), ids).unwrap().0;
        ui.m.delay = 1e-6;
        assert_ne!(ui.catalog_snapshot(tile(measures::power::RIPPLE), ids).unwrap().0, screen);
        assert_eq!(
            ui.catalog_snapshot(tile(measures::power::RIPPLE), [ids[0], WaveId::Ch(3), ids[2], ids[3]]).unwrap().0,
            ui.catalog_snapshot(tile(measures::power::RIPPLE), ids).unwrap().0
        );
    }
    #[test]
    fn missing_data_and_alignment_budget_are_explicit_not_zero() {
        let mut ui = fixture();
        put(&mut ui, 0, vec![0.; 4000], 0., 1e-9);
        ui.m.cat = vec![row(tile(measures::jitter::EYE_HEIGHT))];
        let r = wait(&mut ui, tile(measures::jitter::EYE_HEIGHT));
        assert!(r.value.is_nan());
        let missing = ui.catalog_reading(
            tile(measures::double_pulse::VPEAK),
            [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)],
        );
        assert!(!missing.computing && missing.value.is_nan() && missing.reason.is_some());
        // Metadata-only impossible span verifies the guard runs before indexing/allocation.
        let a = Input {
            id: WaveId::Ref(0),
            samples: Samples::Reference(Arc::new(vec![0., 1.])),
            lo: 0,
            hi: MAX_POINTS + 1,
            t0: 0.,
            dt: 1.,
        };
        assert!(align_inputs(&[a]).unwrap_err().contains("bound"));
    }
    #[test]
    fn every_wave_id_completes_through_backend_with_missing_domain_data_not_placeholder_values() {
        let mut ui = fixture();
        for r in 0..4 {
            put(&mut ui, r, vec![1.; 4000], 0., 1e-9);
        }
        let catalog = listed()
            .into_iter()
            .filter(|&c| {
                c.kind == Kind::Module && measures::find(c.id).is_some_and(|x| measures::get(x.0).key() != "example")
            })
            .collect::<Vec<_>>();
        assert_eq!(catalog.len(), 83);
        ui.m.cat = catalog.iter().map(|&c| row(c)).collect();
        for &cat in &catalog {
            let r = wait(&mut ui, cat);
            assert!(!r.computing);
        }
        assert_eq!(wait(&mut ui, tile(measures::power::RIPPLE)).value, 0.);
        assert_eq!(wait(&mut ui, tile(measures::power::INRUSH)).value, 1.);
        assert_eq!(wait(&mut ui, tile(measures::jitter::DC_COMMON)).value, 1.);
        assert!(wait(&mut ui, tile(measures::jitter::EYE_HEIGHT)).value.is_nan());
        assert!(wait(&mut ui, tile(measures::double_pulse::TD_ON)).value.is_nan());
        assert!(ui.azr.catalog_measurements.borrow().cache.len() < catalog.len(), "family results must be shared");
    }
    #[test]
    fn only_explicit_accepted_capture_queue_counts_a_completed_result_once() {
        let (mut ui, shared) = live_catalog();
        put(&mut ui, 0, (0..400_000).map(|i| if i % 20 < 10 { 0.0 } else { 2.0 }).collect(), 0., 1e-9);
        ui.m.cat = vec![row(tile(measures::power::RIPPLE))];
        let ids = [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)];
        deliver(&mut ui, &shared, 3.);
        ui.m.run = RunState::Stop;
        assert_eq!(wait(&mut ui, tile(measures::power::RIPPLE)).value, 2.);
        assert_eq!(ui.measurement_statistics_snapshot_for_test()[0].0, 1);
        for _ in 0..20 {
            ui.poll_catalog_measurements();
            let _ = ui.catalog_reading(tile(measures::power::RIPPLE), ids);
        }
        assert_eq!(ui.measurement_statistics_snapshot_for_test()[0].0, 1);
        ui.m.meas_full_record = false;
        ui.m.tscale = tscales().iter().position(|&v| (v - 100e-9).abs() < 1e-14).unwrap();
        ui.m.delay = 1e-6;
        assert_eq!(wait(&mut ui, tile(measures::power::RIPPLE)).value, 2.);
        assert_eq!(ui.measurement_statistics_snapshot_for_test()[0].0, 1, "stopped pan is not a capture");
    }

    #[test]
    fn mixed_origin_interval_readouts_match_independent_common_mode_math() {
        let mut ui = fixture();
        put(&mut ui, 0, vec![0., 1., 2., 3., 4., 5., 6., 7.], -1.5, 0.5);
        put(&mut ui, 1, vec![0., 1., 2., 3., 4., 5.], -2.0, 1.0);
        ui.m.cat = vec![row(tile(measures::jitter::DC_COMMON)), row(tile(measures::jitter::AC_COMMON))];
        ui.m.eye_hp = false;
        assert_eq!(wait(&mut ui, tile(measures::jitter::DC_COMMON)).value, 3.25);
        assert_eq!(wait(&mut ui, tile(measures::jitter::AC_COMMON)).value, 4.5);
        assert_eq!(ui.azr.catalog_measurements.borrow().submitted, 1);
    }

    fn live_catalog() -> (Ui, crate::board::HwShared) {
        let shared = crate::board::HwShared::default();
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        for (i, ch) in ui.m.ch.iter_mut().enumerate() {
            ch.on = i == 0;
        }
        let ch = WaveId::Ch(0);
        ui.m.meas.clear();
        ui.m.meas2.clear();
        ui.m.cat = vec![(measures::power::RIPPLE, ch, ch, ch, ch)];
        ui.m.meas_full_record = true;
        ui.m.tscale = tscales().iter().position(|&t| t == 200e-9).unwrap();
        ui.m.run = RunState::Run;
        ui.step(0.02);
        (ui, shared)
    }

    fn enqueue(ui: &Ui, shared: &crate::board::HwShared, peak: f32, reread: bool) {
        let mut hw = crate::board::lock(shared);
        let seq = ui.counts.records + hw.queue.len() as u64 + 1;
        hw.queue.push_back(crate::board::Frame {
            seq,
            stamp: ui.m.hw_stamp,
            dt: 1e-9,
            pre: 2048,
            reread,
            ch: [(0..4096).map(|i| (i % 2) as f32 * peak).collect(), vec![], vec![], vec![]],
            ..Default::default()
        });
        if reread {
            assert_ne!(hw.final_ack, hw.final_req);
            hw.final_ack = hw.final_req;
        }
    }

    fn deliver(ui: &mut Ui, shared: &crate::board::HwShared, peak: f32) {
        enqueue(ui, shared, peak, false);
        ui.step(0.02);
    }

    fn stop_and_reread(ui: &mut Ui, shared: &crate::board::HwShared) {
        ui.m.run = RunState::Stop;
        ui.step(0.02);
        enqueue(ui, shared, 5., true);
        ui.step(0.02);
    }

    #[derive(Debug, PartialEq)]
    enum Completion {
        Off,
        Immediate,
        SameStep,
        Delayed,
    }

    fn background_stop(mode: Completion) {
        let (mut ui, shared) = live_catalog();
        let (tx, jobs) = std::sync::mpsc::channel::<MeasJob>();
        let (done, rx) = std::sync::mpsc::channel();
        if mode != Completion::Off {
            ui.meas_bg.worker = Some(MeasWorker { tx, rx, busy: false });
        }
        let finish = |(n, work): MeasJob| {
            let inputs: Vec<MeasWork> =
                work.iter().map(|(c, v, dt, min, p)| (*c, v.samples(), *dt, *min, *p)).collect();
            done.send((n, measure_channels(&inputs))).unwrap();
        };
        enqueue(&ui, &shared, 3., false);
        ui.step(0.02);
        if mode == Completion::Immediate {
            finish(jobs.try_recv().unwrap());
            ui.step(0.02);
        }
        ui.m.run = RunState::Stop;
        ui.step(0.02);
        enqueue(&ui, &shared, 5., true);
        if mode == Completion::SameStep {
            finish(jobs.try_recv().unwrap());
        }
        ui.step(0.02);
        assert!(ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.reread);
        if mode == Completion::Delayed {
            finish(jobs.try_recv().unwrap());
        }
        for (ticks, expected) in [(12, (1, 3.)), (20, (1, 3.)), (20, (0, 0.))] {
            if expected.0 == 0 {
                ui.clear_measurement_statistics();
            }
            for _ in 0..ticks {
                if let Some(worker) = ui.azr.catalog_measurements.borrow_mut().worker.as_mut().filter(|w| w.busy()) {
                    worker.wait_ready().unwrap();
                }
                if let Ok(job) = jobs.try_recv() {
                    finish(job);
                }
                ui.step(0.02);
            }
            assert_eq!(ui.results.rows.first().map_or((0, 0.), |r| (r.n, r.sum)), expected, "{mode:?}");
            assert_eq!(ui.catalog_reading(tile(measures::power::RIPPLE), [WaveId::Ch(0); 4]).value, 5.);
        }
    }

    #[test]
    fn background_stop_delayed() {
        background_stop(Completion::Delayed);
    }
    #[test]
    fn background_stop_same_step() {
        background_stop(Completion::SameStep);
    }
    #[test]
    fn background_stop_immediate() {
        background_stop(Completion::Immediate);
    }
    #[test]
    fn background_stop_worker_off() {
        background_stop(Completion::Off);
    }

    #[test]
    fn late_answer_preserves_the_pending_row_for_the_current_delivery() {
        for clear in [false, true] {
            let (mut ui, shared) = live_catalog();
            let cat = tile(measures::power::RIPPLE);
            put(&mut ui, 0, vec![0., 2., 0., 2.], 0., 1e-9);
            ui.m.cat = vec![row(cat)];
            let (worker, jobs, send) = Worker::manual();
            ui.azr.catalog_measurements.borrow_mut().worker = Some(worker);
            let finish = |job: Job| assert!(send.send(job.finish()).is_ok());
            deliver(&mut ui, &shared, 3.);
            let old = jobs.try_recv().unwrap();
            if clear {
                ui.clear_display();
                ui.step(0.02);
            }
            deliver(&mut ui, &shared, 3.);
            finish(old);
            ui.poll_catalog_measurements();
            assert_eq!(ui.results.rows[0].n, 0, "a late answer contributed");
            let current = jobs.try_recv().expect("current delivery still needs its contribution");
            assert!(current.cached.is_some(), "unchanged inputs need no second sample scan");
            finish(current);
            ui.poll_catalog_measurements();
            assert_eq!((ui.results.rows[0].n, ui.results.rows[0].sum), (1, 2.));
            deliver(&mut ui, &shared, 3.);
            assert_eq!((ui.results.rows[0].n, ui.results.rows[0].sum), (2, 4.), "cached value");
            ui.meas_bg.new = true;
            ui.step(0.01);
            assert_eq!(ui.results.rows[0].n, 2, "another measurement pass for the same delivery");
            stop_and_reread(&mut ui, &shared);
            assert_eq!(ui.results.rows[0].n, 2, "a final raw reread only replaces the view");
            assert!(jobs.try_recv().is_err());
        }
    }

    #[test]
    fn catalog_pending_reference_progresses_during_live_replacement() {
        let (mut ui, shared) = live_catalog();
        let cat = tile(measures::power::RIPPLE);
        put(&mut ui, 0, vec![0., 2., 0., 2.], 0., 1e-9);
        ui.m.cat.push(row(cat));
        let (worker, jobs, send) = Worker::manual();
        ui.azr.catalog_measurements.borrow_mut().worker = Some(worker);
        deliver(&mut ui, &shared, 3.);
        let mut held = jobs.try_recv().unwrap();
        let refs = [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)];
        assert!(ui.catalog_reading(cat, refs).computing);
        for peak in 4..=7 {
            deliver(&mut ui, &shared, peak as f32);
            assert!(jobs.try_recv().is_err(), "only one job may be outstanding");
            assert!(send.send(held.finish()).is_ok());
            ui.poll_catalog_measurements();
            let reading = ui.catalog_reading(cat, refs);
            if !reading.computing {
                assert_eq!(reading.value, 2.);
                assert_eq!(ui.results.rows[0].n, 0, "no superseded live capture counted");
                let current = jobs.try_recv().expect("statistics must get a turn after the display");
                assert_eq!(current.row, ui.m.cat[0]);
                assert_eq!(current.capture, ui.counts.records);
                assert!(send.send(current.finish()).is_ok());
                ui.poll_catalog_measurements();
                assert_eq!((ui.results.rows[0].n, ui.results.rows[0].sum), (1, peak as f64));
                return;
            }
            held = jobs.try_recv().expect("pending work must be admitted");
        }
        panic!("stable reference still computing after four admissions");
    }

    fn manual_catalog_worker(ui: &mut Ui) -> impl Fn(&mut Ui) + use<> {
        let (worker, jobs, send) = Worker::manual();
        ui.azr.catalog_measurements.borrow_mut().worker = Some(worker);
        move |ui| {
            ui.poll_catalog_measurements();
            // The statistics and display can each request one job per selected row.
            for _ in 0..2 * ui.m.cat.len() {
                let Ok(job) = jobs.try_recv() else { return };
                assert!(send.send(job.finish()).is_ok());
                ui.poll_catalog_measurements();
            }
            assert!(jobs.try_recv().is_err());
        }
    }

    #[test]
    fn catalog_statistics_sample_the_newest_record_of_a_batch_once() {
        let (mut ui, shared) = live_catalog();
        ui.m.trig_type = TrigType::Pulse;
        ui.step(0.02); // publish the new trigger stamp before queuing frames
        assert!(!ui.fast_ok());
        put(&mut ui, 0, vec![0., 2., 0., 2.], 0., 1e-9);
        ui.m.cat.push(row(tile(measures::power::RIPPLE)));
        let settle = manual_catalog_worker(&mut ui);
        let totals = |ui: &Ui| ui.results.rows.iter().map(|r| (r.n, r.sum)).collect::<Vec<_>>();
        deliver(&mut ui, &shared, 1.);
        settle(&mut ui);
        assert_eq!(totals(&ui), [(1, 1.), (1, 2.)]);
        let records = ui.counts.records;
        let clones = ui.azr.catalog_measurements.borrow().stats_model_clones;
        for peak in 1..=10 {
            enqueue(&ui, &shared, peak as f32, false);
        }
        ui.step(0.02);
        settle(&mut ui);
        assert_eq!(ui.counts.records - records, 10);
        assert_eq!(
            (totals(&ui), ui.azr.catalog_measurements.borrow().stats_model_clones - clones),
            (vec![(2, 11.), (2, 4.)], 1)
        );
    }

    #[test]
    fn catalog_statistics_keep_the_delivery_before_a_reread_in_the_same_batch() {
        let (mut ui, shared) = live_catalog();
        ui.m.trig_type = TrigType::Pulse;
        ui.step(0.02);
        let rows = std::mem::take(&mut ui.m.cat);
        deliver(&mut ui, &shared, 1.);
        ui.m.cat = rows;
        ui.m.run = RunState::Stop;
        ui.step(0.02);
        let settle = manual_catalog_worker(&mut ui);
        enqueue(&ui, &shared, 3., false);
        enqueue(&ui, &shared, 5., true);
        let records = ui.counts.records;
        ui.step(0.02);
        assert_eq!(ui.counts.records - records, 2);
        assert!(ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.reread);
        settle(&mut ui);
        assert_eq!((ui.results.rows[0].n, ui.results.rows[0].sum), (1, 3.));
    }

    #[test]
    fn held_statistics_keep_measurement_busy_without_a_display_request() {
        let (mut ui, shared) = live_catalog();
        let (tx, _jobs) = std::sync::mpsc::channel();
        let (_done, rx) = std::sync::mpsc::channel();
        ui.meas_bg.worker = Some(MeasWorker { tx, rx, busy: false });
        let (worker, jobs, send) = Worker::manual();
        ui.azr.catalog_measurements.borrow_mut().worker = Some(worker);
        deliver(&mut ui, &shared, 3.);
        ui.step(0.02); // service poll admits the queued statistics job
        let held = jobs.try_recv().unwrap();
        assert!(ui.azr.catalog_measurements.borrow().pending.is_empty());
        assert!(ui.catalog_measurement_busy());
        assert!(send.send(held.finish()).is_ok());
        ui.poll_catalog_measurements();
        assert!(!ui.catalog_measurement_busy());
    }

    #[test]
    fn duplicate_catalog_rows_count_the_first_row_once() {
        let (mut ui, shared) = live_catalog();
        ui.m.cat.push(ui.m.cat[0]);
        let (worker, jobs, send) = Worker::manual();
        ui.azr.catalog_measurements.borrow_mut().worker = Some(worker);
        deliver(&mut ui, &shared, 3.);
        assert!(send.send(jobs.try_recv().unwrap().finish()).is_ok());
        ui.poll_catalog_measurements();
        assert_eq!((ui.results.rows[0].n, ui.results.rows[0].sum), (1, 3.));
        assert_eq!(ui.results.rows[1].n, 0);
    }

    #[test]
    fn stop_reread_preserves_the_in_flight_channel_stat_once() {
        stop_reread_with_catalog_jobs(false, false);
    }

    #[test]
    fn stop_reread_preserves_a_queued_channel_stat_once() {
        stop_reread_with_catalog_jobs(true, false);
    }

    #[test]
    fn stop_reread_preserves_a_queued_second_module_stat_once() {
        stop_reread_with_catalog_jobs(false, true);
    }

    fn stop_reread_with_catalog_jobs(older_delivery: bool, second_module: bool) {
        let (mut ui, shared) = live_catalog();
        let ch = WaveId::Ch(0);
        ui.m.ch[0].on = true;
        ui.m.cat = vec![(measures::power::RIPPLE, ch, ch, ch, ch)];
        if second_module {
            ui.m.cat.push((measures::power::INRUSH, ch, ch, ch, ch));
        }
        let (worker, jobs, send) = Worker::manual();
        ui.azr.catalog_measurements.borrow_mut().worker = Some(worker);
        deliver(&mut ui, &shared, if older_delivery { 2. } else { 3. });
        let held = jobs.try_recv().unwrap();
        if older_delivery {
            deliver(&mut ui, &shared, 3.);
        }
        let frame = Arc::downgrade(&ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame);
        stop_and_reread(&mut ui, &shared);
        {
            let state = ui.azr.catalog_measurements.borrow();
            assert_eq!(state.stats.len(), ui.m.cat.len());
            for job in &state.stats {
                assert!(Arc::ptr_eq(&job.model, &state.stats[0].model));
                assert!(matches!(&job.inputs[..], [Input { samples: Samples::Native(owner, 0), .. }]
                    if Weak::ptr_eq(&Arc::downgrade(owner), &frame)));
            }
        }
        assert!(jobs.try_recv().is_err());
        assert!(send.send(held.finish()).is_ok());
        ui.poll_catalog_measurements();
        assert!(ui.azr.catalog_measurements.borrow().cache.is_empty());
        for _ in 0..2 * ui.m.cat.len() {
            let Ok(job) = jobs.try_recv() else { break };
            assert!(send.send(job.finish()).is_ok());
            ui.poll_catalog_measurements();
        }
        for (i, &(id, ..)) in ui.m.cat.iter().enumerate() {
            assert_eq!(ui.catalog_reading(tile(id), [ch; 4]).value, 5.);
            assert_eq!((ui.results.rows[i].n, ui.results.rows[i].sum), (1, 3.), "row {id}");
        }
    }

    #[test]
    fn clear_cancels_old_accounting_even_when_capture_number_is_reused() {
        let (mut ui, shared) = live_catalog();
        put(&mut ui, 0, (0..400_000).map(|i| if i % 20 < 10 { 0.0 } else { 2.0 }).collect(), 0., 1e-9);
        ui.m.cat = vec![row(tile(measures::power::RIPPLE))];
        let ids = [WaveId::Ref(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)];
        let (worker, jobs, send) = Worker::manual();
        ui.azr.catalog_measurements.borrow_mut().worker = Some(worker);
        deliver(&mut ui, &shared, 3.);
        let answer = jobs.try_recv().unwrap().finish();
        ui.clear_display();
        ui.counts.records = 0; // deliberately reuse the delivery identity across epochs
        ui.step(0.02);
        deliver(&mut ui, &shared, 3.);
        assert_eq!(ui.counts.records, 1);
        assert!(send.send(answer).is_ok());
        ui.poll_catalog_measurements();
        assert_eq!(ui.catalog_reading(tile(measures::power::RIPPLE), ids).value, 2.0, "a valid value may still cache");
        assert!(ui.results.rows.iter().all(|row| row.n == 0), "pre-Clear capture must never repopulate statistics");
    }

    #[test]
    fn processed_channel_reused_buffer_and_capture_after_clear_cannot_reuse_old_samples() {
        let mut ui = fixture();
        ui.m.ch[0].on = true;
        ui.counts.records = 1;
        ui.last[0] = Some(Record {
            t0: 0.0,
            dt: 1e-9,
            ch: [vec![0.0, 2.0, 0.0, 2.0], Vec::new(), Vec::new(), Vec::new()],
            triggered: true,
            partial: false,
            raw: None,
            la: None,
            pairs: false,
            peak: false,
            point_sampled: false,
            input: Default::default(),
        });
        let ids = [WaveId::Ch(0), WaveId::Ref(1), WaveId::Ref(2), WaveId::Ref(3)];
        ui.m.cat = vec![(measures::power::RIPPLE, ids[0], ids[1], ids[2], ids[3])];
        let read = |ui: &mut Ui| {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                ui.poll_catalog_measurements();
                let r = ui.catalog_reading(tile(measures::power::RIPPLE), ids);
                if !r.computing {
                    return r.value;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        assert_eq!(read(&mut ui), 2.0);
        let pointer = ui.last[0].as_ref().unwrap().ch[0].as_ptr();
        // Clear's reset generation changes while the accepted sequence is reused.
        // Mutate the same allocation to make allocator reuse deterministic.
        ui.reset_catalog_statistics();
        ui.counts.records = 1;
        ui.last[0].as_mut().unwrap().ch[0][1] = 9.0;
        assert_eq!(ui.last[0].as_ref().unwrap().ch[0].as_ptr(), pointer);
        assert_eq!(read(&mut ui), 9.0, "pre-clear processed snapshot must not survive reused pointer/capture");
    }

    #[test]
    fn pcie4_default_full_ssc_samples_report_nrz_rate_and_stopped_pan_recomputes_the_window() {
        let lane = oos_dsp::serial::LANES[3];
        let dt = oos_dsp::serial::dt_of(&lane);
        let samples = oos_dsp::serial::try_generate(&lane).unwrap();
        assert_eq!(samples.len(), 3_878_788);
        let mut ui = fixture();
        ui.m.meas_full_record = false;
        ui.m.zoom = false;
        ui.m.tscale = tscales().iter().position(|&s| s == 50e-9f32).unwrap();
        ui.m.tfine = 1.0;
        ui.m.delay = 28.6e-6;
        put(&mut ui, 0, samples, 0.0, dt);
        ui.refs[0].as_mut().unwrap().vpd = 0.2;
        ui.session_is_sim = true;
        ui.m.sim_slot = 0;
        ui.replay.sim_revision = 1;
        ui.m.sim_rate = 1e9;
        ui.m.cat = vec![
            row(tile(measures::serial::DATA_RATE)),
            row(tile(measures::jitter::BIT_RATE)),
            row(tile(measures::serial::UNIT_INTERVAL)),
        ];
        ui.relayout();
        let owner = Arc::clone(&ui.refs[0].as_ref().unwrap().v);
        let counters = (ui.counts.wfm_total, ui.counts.records, ui.replay.captures);
        let ideal = oos_dsp::hss::ssc_edge_times(
            owner.len() / 8 + 4096,
            lane.bits_per_s,
            lane.ssc_deviation,
            lane.ssc_hz,
            "Down-spread only",
        );
        let bits = oos_dsp::hss::prbs_bits(lane.prbs as u32, ideal.len()).unwrap();
        let independent_rate = |ui: &Ui| {
            let r = ui.refs[0].as_ref().unwrap();
            let (lo, hi) = ui.measurement_bounds(r.v.len(), r.t0, r.dt);
            let v = &r.v[lo..hi];
            let low = v.iter().copied().fold(f32::INFINITY, f32::min);
            let high = v.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let threshold = (low + high) as f64 * 0.5;
            let crossings = v
                .windows(2)
                .enumerate()
                .filter_map(|(i, p)| {
                    let (a, b) = (p[0] as f64, p[1] as f64);
                    ((a < threshold) != (b < threshold))
                        .then(|| (((lo + i) as f64 + (threshold - a) / (b - a)) * dt, b > a))
                })
                .collect::<Vec<_>>();
            // Known generated PRBS symbol ordinals are an independent run-count oracle.
            // Match observed transitions to the pre-jitter SSC lattice; measure elapsed time
            // from actual samples, never return the preset rate or use the DSP UI estimator.
            let indices = crossings
                .iter()
                .map(|&(time, rising)| {
                    let j = ideal.partition_point(|edge| *edge < time);
                    let index = if j == ideal.len() || j > 0 && (ideal[j - 1] - time).abs() < (ideal[j] - time).abs() {
                        j - 1
                    } else {
                        j
                    };
                    assert!(index > 0 && bits[index] != bits[index - 1]);
                    assert_eq!(bits[index] == 1, rising);
                    index
                })
                .collect::<Vec<_>>();
            assert!(indices.windows(2).all(|pair| pair[1] > pair[0]), "one observation per actual PRBS transition");
            (indices.last().unwrap() - indices[0]) as f64 / (crossings.last().unwrap().0 - crossings[0].0)
        };
        let oracle = independent_rate(&ui);
        let rate = wait(&mut ui, tile(measures::serial::DATA_RATE));
        let clock = wait(&mut ui, tile(measures::jitter::BIT_RATE));
        let interval = wait(&mut ui, tile(measures::serial::UNIT_INTERVAL));
        assert!(rate.quality.contains("NRZ") && rate.quality.contains("limited"));
        assert!((rate.value - oracle).abs() / oracle < 0.001, "{} vs oracle{}", rate.value, oracle);
        assert!((clock.value - oracle).abs() / oracle < 0.001);
        assert!((interval.value * rate.value - 1.0).abs() < 1e-12);
        assert!(rate.value > 15.9e9 && rate.value < 16.1e9, "accepted data, not the pending1G SIM setting");
        assert_eq!(tile(measures::serial::DATA_RATE).unit, "b/s");
        assert_eq!(tile(measures::jitter::BIT_RATE).unit, "b/s");
        let a = ui.meas_analysis(WaveId::Ref(0)).unwrap().0;
        assert!(rate.value / a.get(Meas::Freq) > 3.8 && rate.value / a.get(Meas::Freq) < 4.2);
        assert!((a.est_ui * rate.value - 1.0).abs() < 1e-12);
        assert!((a.pll_ui * clock.value - 1.0).abs() < 0.001);
        let area = ui.wave_area();
        let (x, y) = (area.x + area.w / 3, area.y + area.h / 2);
        for _ in 0..11 {
            ui.handle(Ev::Wheel { x, y, steps: 32, ctrl: false, shift: false, alt: false });
        }
        ui.step(0.0);
        let panned = wait(&mut ui, tile(measures::serial::DATA_RATE));
        let panned_clock = wait(&mut ui, tile(measures::jitter::BIT_RATE));
        let oracle = independent_rate(&ui);
        assert!((panned.value - oracle).abs() / oracle < 0.001);
        assert!((panned_clock.value - oracle).abs() / oracle < 0.001);
        assert!((panned.value - rate.value).abs() > 1e6, "SSC rate follows the stopped physical gate");
        assert!(Arc::ptr_eq(&owner, &ui.refs[0].as_ref().unwrap().v));
        assert_eq!((ui.counts.wfm_total, ui.counts.records, ui.replay.captures), counters);
        assert_eq!(ui.m.run, RunState::Stop);
    }

    #[test]
    fn nrz_rate_is_missing_when_no_ui_can_be_recovered_instead_of_using_a_cycle_fallback() {
        let mut ui = fixture();
        put(&mut ui, 0, vec![0.0; 1000], 0.0, 1e-9);
        ui.m.cat = vec![row(tile(measures::serial::DATA_RATE)), row(tile(measures::serial::UNIT_INTERVAL))];
        for cat in [tile(measures::serial::DATA_RATE), tile(measures::serial::UNIT_INTERVAL)] {
            let r = wait(&mut ui, cat);
            assert!(r.value.is_nan() && r.reason.is_some());
        }
    }

    // Break it catches: the answer of a background measurement marking the phosphor maps for clearing (`dirty_map`).
    // The next step then emptied the live picture, and without a new record in that step the traces were gone until one
    // came: on a DHO924S with six rows of the measurement page, 8 records and 18 pictures a second, a third of the
    // pictures had no channel traces. With persistence the collected picture started over at every answer.
    #[test]
    fn a_measurement_that_finishes_leaves_the_live_picture() {
        for persist in [0, PERSIST.len() - 1] {
            let shared: crate::board::HwShared = Default::default();
            let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
            ui.m.run = RunState::Run;
            ui.m.persist = persist;
            ui.m.trig_level = 0.15;
            for c in 1..NCH {
                ui.m.ch[c].on = false;
            }
            ui.m.meas.clear();
            ui.m.meas2.clear();
            let ch = WaveId::Ch(0);
            ui.m.cat = vec![(measures::power::RIPPLE, ch, ch, ch, ch)];
            // the first step publishes the settings; then one record: 100 k samples over 1.2 screens, a 0.3 V square
            ui.step(0.033);
            let window = ui.m.time_per_div() as f64 * HDIV as f64;
            let n = 100_000usize;
            let v: Vec<f32> = (0..n).map(|k| if (k / 4000) % 2 == 1 { 0.3 } else { 0.0 }).collect();
            let frame = crate::board::Frame {
                seq: 1,
                stamp: ui.m.hw_stamp,
                dt: window * 1.2 / n as f64,
                pre: n / 2,
                ch: [v, Vec::new(), Vec::new(), Vec::new()],
                ..Default::default()
            };
            shared.lock().unwrap().queue.push_back(frame);
            ui.step(0.033);
            let picture = ui.ph.map[0].clone();
            assert!(picture.iter().any(|&c| c != 0), "the record is in the picture");
            // the screen asks for the value, which starts the analysis; then steps without a new record until its
            // answer is in (the time limit only guards against a worker that never answers)
            let _ = ui.meas_rows();
            assert!(ui.azr.catalog_measurements.borrow().submitted > 0, "the row is worked out in the background");
            let end = Instant::now() + Duration::from_secs(30);
            loop {
                ui.step(0.033);
                assert!(ui.ph.map[0] == picture, "persistence {persist}: the traces left the picture with the answer");
                if !ui.catalog_measurement_busy() {
                    break;
                }
                assert!(Instant::now() < end, "the measurement did not finish");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}
