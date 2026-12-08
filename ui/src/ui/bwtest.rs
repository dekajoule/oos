// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Bandwidth test page (Analysers > Bandwidth, docs/bandwidth-test.md): the front end's step response from a fast
//! square wave (pulse generator) on one channel. The record is folded over the signal period (equivalent time, also
//! above Nyquist with a frequency hint), then `oos_dsp::bandwidth::measure` gives the 10-90 % rise time, the
//! overshoot and |H(f)| with its -3 dB point. Left: the edge, right: the magnitude response. Updated at most twice a
//! second; the page's fold runs on the `bandwidth` thread (`Worker`), cancelled at the entry point's checkpoints when
//! its settings change. The newest record waits for the thread and goes out when it is free, also when no record
//! follows (STOP, end of Single); the page shows the last result, marked `updating` while a newer record's fold is
//! out or waits. The SCPI
//! facts take the page's result when it is of the same frame and settings, else measure on the frame loop within a
//! fixed bound (`FACTS_SAMPLES`, `FACTS_CHECKS`) and are unavailable (9.9E37) beyond it.

use super::menu_text::on_off;
use super::worker::Worker;
use super::*;
use oos_dsp::bandwidth::{self, Cancelled, Measurement};
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

/// Frequency hints: 0 = Auto (the signal is below Nyquist, its tone is taken as it is).
const HINTS: [f64; 16] =
    [0.0, 1e6, 2e6, 5e6, 10e6, 20e6, 50e6, 100e6, 150e6, 200e6, 250e6, 300e6, 400e6, 500e6, 750e6, 1e9];
/// Bins per period of the folded picture.
const BINS: [usize; 5] = [250, 500, 1000, 2000, 5000];

/// The most samples the SCPI facts measure on the frame loop. A longer record is answered from the page's result of
/// the same frame and settings, or not at all.
const FACTS_SAMPLES: usize = 1 << 16;
/// The checkpoints of `bandwidth::measure` the facts allow on the frame loop: a record of `FACTS_SAMPLES` needs about
/// 160 (one per 4096 sample visits, and between the stages), past this the measurement is cancelled.
const FACTS_CHECKS: usize = 192;

/// What a fold is of: the source, the settings stamp of the hardware, the frame and its window (None for the screen
/// record, which has no identity: `copy` counts its copies, so each one has its own key) and the test's settings. A
/// result whose key is not the one sent last, or whose settings are no longer the model's, is dropped. The frame is
/// held weakly: it keeps its identity, not its samples.
#[derive(Clone, Debug)]
struct Key {
    src: usize,
    stamp: u64,
    frame: Option<(Weak<crate::board::Frame>, usize, usize)>,
    copy: u64,
    bins: usize,
    hint: f64,
}

impl Key {
    fn settings(&self) -> (usize, u64, usize, f64) {
        (self.src, self.stamp, self.bins, self.hint)
    }
}

impl PartialEq for Key {
    fn eq(&self, o: &Key) -> bool {
        let frame = match (&self.frame, &o.frame) {
            (Some((a, i0, i1)), Some((b, j0, j1))) => Weak::ptr_eq(a, b) && (i0, i1) == (j0, j1),
            (a, b) => a.is_none() && b.is_none(),
        };
        frame && self.copy == o.copy && self.settings() == o.settings()
    }
}

/// One fold: the samples where the record keeps them (the frame's `Arc`, no copy) or the screen record's own copy,
/// and the flag that cancels it.
struct Job {
    key: Key,
    src: MeasSrc,
    dt: f64,
    stop: Arc<AtomicBool>,
}

/// The thread's answer: the points folded, their interval and the measurement.
struct Done {
    key: Key,
    n: usize,
    dt: f64,
    out: Result<Option<Measurement>, Cancelled>,
}

/// The fold in the background: the worker (started with the first fold), the key and the stop flag of the job out
/// (None once the frame loop decided otherwise), the newest record's fold waiting for the thread (its samples held,
/// so it can go out when no record follows), the count of screen-record copies, and the key of the result shown
/// (`azr.bw`, None there: no edge).
#[derive(Default)]
pub(in crate::ui) struct Background {
    worker: Option<Worker<Job, Done>>,
    want: Option<Key>,
    stop: Option<Arc<AtomicBool>>,
    newest: Option<Job>,
    copies: u64,
    shown: Option<Key>,
}

impl Background {
    /// A newer record's fold than the one shown is out or waits: the page shows the last result as `updating`.
    fn busy(&self) -> bool {
        self.newest.is_some() || (self.want.is_some() && self.worker.as_ref().is_some_and(Worker::busy))
    }

    /// The job out and the one waiting are no longer wanted: the job out stops at its next checkpoint.
    fn cancel(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        (self.want, self.newest) = (None, None);
    }
}

impl Drop for Background {
    /// The end of oos-ui does not wait for a deep fold.
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
thread_local! {
    /// What `measure` was handed on this thread: (samples, checkpoints). The frame loop is the test's thread.
    static TOUCHED: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// `bandwidth::measure`, counted in tests.
fn measure(
    v: &[f32],
    dt: f64,
    hint: f64,
    bins: usize,
    mut stop: impl FnMut() -> bool,
) -> Result<Option<Measurement>, Cancelled> {
    #[cfg(test)]
    TOUCHED.with(|t| t.set((t.get().0 + v.len(), t.get().1)));
    bandwidth::measure(v, dt, hint, bins, || {
        #[cfg(test)]
        TOUCHED.with(|t| t.set((t.get().0, t.get().1 + 1)));
        stop()
    })
}

/// The thread's side.
fn run(job: Job) -> Done {
    let v = job.src.samples();
    let out = measure(v, job.dt, job.key.hint, job.key.bins, || job.stop.load(Ordering::Relaxed));
    Done { key: job.key, n: v.len(), dt: job.dt, out }
}

impl Ui {
    pub(super) fn bw_items(&self) -> Vec<Item> {
        vec![Item::BwOn, Item::BwSrc, Item::BwHint, Item::BwBins]
    }

    pub(super) fn bw_kind(it: Item) -> Option<Kind> {
        Some(match it {
            Item::BwOn | Item::BwSrc | Item::BwHint | Item::BwBins => Kind::Choice,
            _ => return None,
        })
    }

    pub(super) fn bw_label(it: Item) -> Option<&'static str> {
        Some(match it {
            Item::Open(MenuId::BwTest) => "Bandwidth",
            Item::BwOn => "View",
            Item::BwSrc => "Source",
            Item::BwHint => "Signal freq",
            Item::BwBins => "Bins / period",
            _ => return None,
        })
    }

    fn hint_name(h: f64) -> String {
        if h == 0.0 {
            "Auto".into()
        } else {
            si_short(h, "Hz")
        }
    }

    pub(super) fn bw_value(&self, it: Item) -> Option<String> {
        let m = &self.m;
        Some(match it {
            Item::BwOn => on_off(m.view == AView::Step),
            Item::BwSrc => format!("CH{}", m.bw_src + 1),
            Item::BwHint => Self::hint_name(m.bw_hint),
            Item::BwBins => m.bw_bins.to_string(),
            _ => return None,
        })
    }

    pub(super) fn bw_options(&self, it: Item) -> Option<Vec<String>> {
        Some(match it {
            Item::BwOn => vec!["Off".into(), "On".into()],
            Item::BwSrc => ch_names(),
            Item::BwHint => HINTS.iter().map(|&h| Self::hint_name(h)).collect(),
            Item::BwBins => BINS.iter().map(|b| b.to_string()).collect(),
            _ => return None,
        })
    }

    pub(super) fn bw_adjust(&mut self, it: Item, d: i32) -> bool {
        let m = &mut self.m;
        match it {
            Item::BwOn => super::analysers::toggle_view(m, AView::Step),
            Item::BwSrc => m.bw_src = src_step(m.bw_src, NCH, d),
            Item::BwHint => {
                let i = HINTS.iter().position(|&h| h >= m.bw_hint * 0.999).unwrap_or(0);
                m.bw_hint = HINTS[step_index(i, HINTS.len(), d)];
            }
            Item::BwBins => {
                let i = BINS.iter().position(|&b| b >= m.bw_bins).unwrap_or(BINS.len() - 1);
                m.bw_bins = BINS[step_index(i, BINS.len(), d)];
            }
            _ => return false,
        }
        self.azr.bw = None;
        self.azr.bw_bg.cancel();
        self.azr.bw_bg.shown = None;
        true
    }

    /// Where the samples the test folds for channel `c` lie in the record's hardware frame (first, end): the whole frame
    /// when there is one (the longer, the finer the folding), else the window the measurements take; None for the
    /// screen record.
    fn bw_range(&self, rec: &Record, c: usize) -> Option<(usize, usize)> {
        let r = rec.raw.as_ref()?;
        if !r.frame.ch[c].is_empty() && r.frame.dt > 0.0 {
            return Some((0, r.frame.ch[c].len()));
        }
        self.meas_frame(rec, c).map(|(_, i0, i1)| (i0, i1))
    }

    /// The samples the test folds for channel `c`, borrowed from the record (`bw_range`).
    pub(super) fn bw_wave<'a>(&self, rec: &'a Record, c: usize) -> (&'a [f32], f64) {
        match (self.bw_range(rec, c), &rec.raw) {
            (Some((i0, i1)), Some(r)) => (&r.frame.ch[c][i0..i1], r.frame.dt),
            _ => (&rec.ch[c], rec.dt),
        }
    }

    /// The key of a fold of channel `c` of `rec` with the test's settings.
    fn bw_key(&self, rec: &Record, c: usize) -> Key {
        let frame = self.bw_range(rec, c).zip(rec.raw.as_ref()).map(|((i0, i1), r)| (Arc::downgrade(&r.frame), i0, i1));
        Key { src: c, stamp: self.m.hw_stamp, frame, copy: 0, bins: self.m.bw_bins, hint: self.m.bw_hint }
    }

    /// The test's settings as the model has them now, as `Key::settings` gives them.
    fn bw_settings(&self) -> (usize, u64, usize, f64) {
        let m = &self.m;
        (m.bw_src.min(NCH - 1), m.hw_stamp, m.bw_bins, m.bw_hint)
    }

    /// The step response the facts read for `id`. The page's result when it is of the same frame and settings;
    /// else measured here on at most `FACTS_SAMPLES` samples and `FACTS_CHECKS` checkpoints, so the frame loop never
    /// scans a deep record. None: no edge, no record, or a record beyond the bound without the page's result.
    pub(super) fn bw_fact(&self, id: WaveId) -> Option<Cow<'_, bandwidth::StepResponse>> {
        if let (WaveId::Ch(c), Some(rec), Some(shown)) = (id, self.last[0].as_ref(), &self.azr.bw_bg.shown) {
            if shown.frame.is_some() && *shown == self.bw_key(rec, c) {
                return self.azr.bw.as_ref().map(Cow::Borrowed);
            }
        }
        let (v, dt) = self.bw_samples(id)?;
        if v.len() < 1000 || !(dt > 0.0) || v.len() > FACTS_SAMPLES {
            return None;
        }
        let mut checks = 0;
        let stop = || {
            checks += 1;
            checks > FACTS_CHECKS
        };
        let m = measure(v, dt, self.m.bw_hint, self.m.bw_bins, stop).ok()??;
        Some(Cow::Owned(m.response))
    }

    /// Per record (analyzer_update): the whole record of the source becomes the newest fold the page wants, unless it is
    /// the one shown or out. It goes to the `bandwidth` thread when the thread is free (`bw_send`), at most twice a
    /// second; until then it waits, holding its samples (the frame's `Arc`, or a copy of the screen record), and a newer
    /// record takes its place. A fold out of settings no longer the model's is cancelled. A record too short is said at
    /// once.
    pub(super) fn bw_update(&mut self, rec: &Record) {
        let c = self.m.bw_src.min(NCH - 1);
        let range = self.bw_range(rec, c);
        let n = range.map_or(rec.ch[c].len(), |(i0, i1)| i1 - i0);
        if n < 1000 {
            self.azr.bw_t = self.now;
            self.azr.bw = None;
            self.azr.bw_bg.cancel();
            self.azr.bw_bg.shown = None;
            self.azr.bw_info = format!("CH{}: record too short ({} points)", c + 1, n);
            return;
        }
        let mut key = self.bw_key(rec, c);
        let bg = &mut self.azr.bw_bg;
        if bg.want.as_ref().is_some_and(|w| w.settings() != key.settings()) {
            bg.cancel();
        }
        if bg.shown.as_ref() == Some(&key) || bg.want.as_ref() == Some(&key) {
            bg.newest = None;
            return;
        }
        let (src, dt) = match (range, &rec.raw) {
            (Some((i0, i1)), Some(r)) => (MeasSrc::Frame(r.frame.clone(), c, i0, i1), r.frame.dt),
            _ => {
                bg.copies += 1;
                key.copy = bg.copies;
                (MeasSrc::Own(rec.ch[c].clone()), rec.dt)
            }
        };
        bg.newest = Some(Job { key, src, dt, stop: Arc::new(AtomicBool::new(false)) });
        self.bw_send();
    }

    /// The newest fold the page wants goes to the thread when it is free and its settings are still the model's; once a
    /// result is shown (one without an edge too), not sooner than half a second after the last one went out.
    fn bw_send(&mut self) {
        let settings = self.bw_settings();
        let bg = &mut self.azr.bw_bg;
        if bg.newest.as_ref().is_some_and(|j| j.key.settings() != settings) {
            bg.newest = None;
        }
        let throttled = bg.shown.is_some() && self.now - self.azr.bw_t < 0.5;
        if bg.newest.is_none() || throttled || bg.worker.as_ref().is_some_and(Worker::busy) {
            return;
        }
        let Some(job) = bg.newest.take() else { return };
        let (key, stop) = (job.key.clone(), job.stop.clone());
        let worker = bg
            .worker
            .get_or_insert_with(|| Worker::spawn("bandwidth", run).expect("start the bandwidth test's worker"));
        match worker.submit(job) {
            Ok(()) => {
                (bg.want, bg.stop) = (Some(key), Some(stop));
                self.azr.bw_t = self.now;
            }
            // the thread is gone: the fold waits for the next one
            Err(std::sync::mpsc::TrySendError::Full(job) | std::sync::mpsc::TrySendError::Disconnected(job)) => {
                (bg.worker, bg.newest) = (None, Some(job));
            }
        }
    }

    /// Every step: a fold out of settings no longer the model's stops, the fold that is done is shown when its key is
    /// still the one wanted, and the newest record's fold goes out when the thread is free.
    pub(in crate::ui) fn bw_poll(&mut self) {
        let settings = self.bw_settings();
        if self.azr.bw_bg.want.as_ref().is_some_and(|w| w.settings() != settings) {
            self.azr.bw_bg.cancel();
        }
        if let Some(done) = self.bw_done() {
            if self.azr.bw_bg.want.as_ref() == Some(&done.key) && done.key.settings() == settings {
                self.azr.bw_bg.want = None;
                self.azr.bw_bg.stop = None;
                self.bw_take(done);
            }
        }
        self.bw_send();
    }

    /// The fold the thread finished, if one did.
    fn bw_done(&mut self) -> Option<Done> {
        let bg = &mut self.azr.bw_bg;
        match bg.worker.as_mut()?.poll() {
            Ok(done) => Some(done),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                bg.worker = None;
                None
            }
        }
    }

    /// A fold still wanted, on the page (`updating` while a newer record's fold is out or waits).
    fn bw_take(&mut self, done: Done) {
        let Ok(out) = done.out else { return };
        self.azr.bw_bg.shown = Some(done.key.clone());
        match out {
            Some(r) => {
                self.azr.bw_info = format!(
                    "{} at {}, {} points, picture step {}",
                    si(r.frequency_hz, "Hz"),
                    si_short(1.0 / done.dt, "Sa/s"),
                    fmt_count(done.n as f64),
                    si(r.picture_step, "s")
                );
                self.azr.bw = Some(r.response);
            }
            None => {
                self.azr.bw = None;
                self.azr.bw_info =
                    format!("CH{}: no periodic edge found (square wave from a pulse generator?)", done.key.src + 1);
            }
        }
    }

    /// Waits for the fold that is out and takes it (tests: the thread's pace is not theirs).
    #[cfg(test)]
    pub(super) fn bw_settle(&mut self) {
        if let Some(worker) = self.azr.bw_bg.worker.as_mut().filter(|w| w.busy()) {
            worker.wait_ready().expect("the bandwidth fold ends");
        }
        self.bw_poll();
    }

    pub(super) fn draw_bw(&self, cv: &mut Canvas) {
        let a = self.plot.area;
        let f = self.fonts();
        let col = CH_COLORS[self.m.bw_src.min(NCH - 1)];
        let Some(r) = &self.azr.bw else {
            let msg = if self.azr.bw_bg.busy() {
                "folding the record".to_string()
            } else if self.azr.bw_info.is_empty() {
                "waiting for a record".to_string()
            } else {
                self.azr.bw_info.clone()
            };
            cv.text_in(&f.m, a, 1, &msg, DIM);
            return;
        };
        let half = a.w / 2;
        // ---- left: the edge, 10 / 50 / 90 % lines
        let (l, t, b) = (a.x + 8, a.y + 30, a.y + a.h - 28);
        let w = half - 16;
        let (lo, hi) = r.levels;
        let span = (hi - lo).max(1e-12);
        let (vmin, vmax) = (lo - 0.15 * span, hi + 0.15 * span);
        let y_of = |v: f64| b - (((v - vmin) / (vmax - vmin)) * (b - t) as f64).round() as i32;
        for (p, name) in [(0.1, "10 %"), (0.5, "50 %"), (0.9, "90 %")] {
            let y = y_of(lo + p * span);
            cv.hline(l, l + w, y, LINE);
            cv.text(&f.s, l + 2, y - 2, name, DIM);
        }
        // around the edge, the edge at a third of the width (the plateaus far away carry no information; the
        // result panel sits lower right)
        let n = r.edge.len();
        let (i0, i1) = (r.edge_at.saturating_sub(n / 16), (r.edge_at + n / 8).min(n));
        let mut prev: Option<(i32, i32)> = None;
        for i in i0..i1 {
            let x = l + ((i - i0) as f64 / (i1 - i0).max(1) as f64 * w as f64) as i32;
            let y = y_of(r.edge[i] as f64);
            if let Some((px, py)) = prev {
                cv.line(px, py, x, y, col);
            }
            prev = Some((x, y));
        }
        let title = "Step (equivalent time)";
        cv.text(&f.s, l, a.y + 16, title, col);
        // the next fold is out: what is shown is of an earlier record (as the Eye page's caption says it)
        if self.azr.bw_bg.busy() {
            cv.text(&f.s, l + f.s.width(title) + 12, a.y + 16, "updating", DIM);
        }
        // ---- right: |H(f)| in dB on a log axis, 0 .. -20 dB
        let (rx, rw) = (a.x + half + 8, half - 16);
        let fmax = r.mag.last().map_or(1e9, |p| p.0);
        let fmin = (fmax / 1000.0).max(r.mag.get(1).map_or(1e6, |p| p.0));
        let x_of = |hz: f64| rx + (((hz.ln() - fmin.ln()) / (fmax.ln() - fmin.ln())) * rw as f64).round() as i32;
        let db_y = |db: f64| t + ((-db).clamp(0.0, 20.0) / 20.0 * (b - t) as f64).round() as i32;
        for db in [0.0, -3.0, -6.0, -10.0, -20.0] {
            let y = db_y(db);
            cv.hline(rx, rx + rw, y, if db == -3.0 { mix(BG, ACCENT, 120) } else { LINE });
            cv.text(&f.s, rx + rw - 40, y - 2, &format!("{:.0} dB", db), DIM);
        }
        let mut d = 10f64.powf(fmin.log10().ceil());
        while d <= fmax {
            let x = x_of(d);
            cv.vline(x, t, b, LINE);
            cv.text(&f.s, x + 2, b + 14, &si_short(d, "Hz"), DIM);
            d *= 10.0;
        }
        let mut prev: Option<(i32, i32)> = None;
        for &(hz, db) in r.mag.iter().filter(|p| p.0 >= fmin) {
            let (x, y) = (x_of(hz), db_y(db));
            if let Some((px, py)) = prev {
                cv.line(px, py, x, y, col);
            }
            prev = Some((x, y));
        }
        if let Some(f3) = r.f3db {
            let x = x_of(f3);
            cv.vline(x, t, b, ACCENT);
        }
        cv.text(&f.s, rx, a.y + 16, "Magnitude |H(f)| from the step", col);
        // ---- results
        let lines = [
            format!("-3 dB: {}", r.f3db.map_or("beyond the picture".to_string(), |x| si(x, "Hz"))),
            format!("Rise 10-90 %: {}  (0.35 / rise = {})", si(r.rise, "s"), si(r.bw_from_rise, "Hz")),
            format!("Overshoot: {:.1} %", r.overshoot),
            self.azr.bw_info.clone(),
        ];
        let pw = lines.iter().map(|s| f.s.width(s)).max().unwrap_or(0) + 16;
        // lower right of the edge plot: below the high plateau, right of the edge (empty there)
        let ph = lines.len() as i32 * 18 + 8;
        let pr = Rect::new((a.x + half - pw - 8).max(a.x + 8), b - ph - 4, pw, ph);
        cv.round(pr, 5, BAR, 230);
        for (i, s) in lines.iter().enumerate() {
            cv.text(&f.s, pr.x + 8, pr.y + 18 + i as i32 * 18, s, if i == 0 { ACCENT } else { TEXT });
        }
    }
}

/// The bandwidth test: the step response of the front end. A procedure: not over SCPI :VIEW, not kept in setups.
pub(super) struct BandwidthPage;

impl super::analysers::Analyser for BandwidthPage {
    fn view(&self) -> AView {
        AView::Step
    }

    fn feature(&self) -> (&'static str, &'static str) {
        ("bwtest", "Bandwidth test")
    }

    fn name(&self) -> &'static str {
        "Bandwidth test"
    }

    fn menu(&self) -> MenuId {
        MenuId::BwTest
    }

    /// Identify (what is connected to the inputs) sits beside it in the start menu.
    fn start(&self) -> Vec<Item> {
        vec![Item::Open(MenuId::BwTest), Item::IdentifyAct]
    }

    fn update(&self, ui: &mut Ui, rec: &Record, _pane: bool) {
        ui.bw_update(rec);
    }

    fn draw(&self, ui: &Ui, cv: &mut Canvas) {
        ui.draw_bw(cv);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_square_gives_a_step_response() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.activate(Item::Open(MenuId::BwTest));
        ui.adjust(Item::BwOn, 1);
        assert_eq!(ui.m.view, AView::Step);
        for _ in 0..40 {
            ui.step(0.05);
        }
        ui.bw_settle();
        let mut cv = Canvas::new(PANEL_W, PANEL_H);
        ui.render(&mut cv);
        // the demo CH1 is a 1 kHz square: an edge is found, the rise time is positive and finite
        let r = ui.azr.bw.as_ref().unwrap_or_else(|| panic!("no result: {}", ui.azr.bw_info));
        assert!(r.rise > 0.0 && r.rise.is_finite(), "{:?}", r.rise);
        assert!(ui.azr.bw_info.contains("Hz"), "{}", ui.azr.bw_info);
        // option lists and stepping stay in range
        ui.adjust(Item::BwHint, 3);
        assert_eq!(ui.m.bw_hint, 5e6);
        ui.adjust(Item::BwBins, 10);
        assert_eq!(ui.m.bw_bins, 5000);
        assert_eq!(ui.options(Item::BwSrc).len(), n_ch());
    }

    /// A square wave of `n` points, period `period` points, edges about two points wide.
    fn square(n: usize, period: f64) -> Vec<f32> {
        (0..n).map(|k| (4.0 * (std::f64::consts::TAU * k as f64 / period).sin()).tanh() as f32).collect()
    }

    fn record(screen: Vec<f32>, dt: f64, frame: Option<(Vec<f32>, f64)>) -> Record {
        Record {
            t0: 0.0,
            dt,
            ch: [screen, Vec::new(), Vec::new(), Vec::new()],
            triggered: true,
            partial: false,
            la: None,
            raw: frame.map(|(v, fdt)| crate::wave::Raw {
                i1: v.len(),
                frame: std::sync::Arc::new(crate::board::Frame {
                    dt: fdt,
                    ch: [v, Vec::new(), Vec::new(), Vec::new()],
                    ..Default::default()
                }),
                i0: 0,
                t0: 0.0,
                conditioned: true,
            }),
            pairs: false,
            peak: false,
            point_sampled: false,
            input: Default::default(),
        }
    }

    /// What the page and the facts give for `rec`: (rise, overshoot, 0.35 / rise, -3 dB point, edge index) of the page,
    /// its info line, RISE, BW and OVER of CH1 and of R1. The numbers as bits.
    fn observe(ui: &mut Ui, rec: Option<Record>) -> (Option<[u64; 5]>, String, [u64; 3], [u64; 3]) {
        let facts = |ui: &Ui, id| ["RISE", "BW", "OVER"].map(|k| ui.fact_bandwidth(k, &[id]).unwrap().to_bits());
        // each input on its own, as after a setting of the page (no cadence from the last one)
        ui.azr.bw = None;
        ui.azr.bw_bg.shown = None;
        ui.azr.bw_info.clear();
        if let Some(rec) = &rec {
            ui.bw_update(rec);
            ui.bw_settle();
        }
        let page = ui.azr.bw.as_ref().map(|r| {
            let f3db = r.f3db.unwrap_or(f64::NAN);
            [r.rise.to_bits(), r.overshoot.to_bits(), r.bw_from_rise.to_bits(), f3db.to_bits(), r.edge_at as u64]
        });
        ui.last[0] = rec;
        (page, ui.azr.bw_info.clone(), facts(ui, WaveId::Ch(0)), facts(ui, WaveId::Ref(0)))
    }

    /// Page and facts of raw, fallback, reference, empty, short and invalid-interval inputs, each number to the bit as
    /// the code gave it when it still copied the samples.
    #[test]
    fn bandwidth_matches_the_copying_baseline() {
        const N: u64 = 0x7ff8_0000_0000_0000;
        type Row = (&'static str, Option<[u64; 5]>, &'static str, [u64; 3], [u64; 3]);
        const BASELINE: [Row; 11] = [
            (
                "raw",
                Some([0x3e29e97e37fccae4, 0x400625a74e1cc9a5, 0x419ba9ab5ee48889, 0x4197b71b47e220e8, 125]),
                "26.8 MHz at 1 GSa/s, 8.19k points, picture step 74.6 ps",
                [0x3e29e97e37fccae4, 0x419ba9ab5ee48889, 0x400625a74e1cc9a5],
                [0x3e44d58646a686e9, 0x418133dc808886e3, 0x4006045cee684422],
            ),
            (
                "fallback",
                Some([0x3e31293e091428cd, 0x400610a759b51ba1, 0x4194e26a92e8c072, 0x4191b64b0b4b830c, 125]),
                "19.7 MHz at 1 GSa/s, 2.00k points, picture step 101 ps",
                [0x3e31293e091428cd, 0x4194e26a92e8c072, 0x400610a759b51ba1],
                [0x3e44d58646a686e9, 0x418133dc808886e3, 0x4006045cee684422],
            ),
            (
                "empty frame",
                Some([0x3e31293e091428cd, 0x400610a759b51ba1, 0x4194e26a92e8c072, 0x4191b64b0b4b830c, 125]),
                "19.7 MHz at 1 GSa/s, 2.00k points, picture step 101 ps",
                [0x3e31293e091428cd, 0x4194e26a92e8c072, 0x400610a759b51ba1],
                [0x3e44d58646a686e9, 0x418133dc808886e3, 0x4006045cee684422],
            ),
            (
                "frame dt 0",
                None,
                "CH1: no periodic edge found (square wave from a pulse generator?)",
                [N, N, N],
                [0x3e44d58646a686e9, 0x418133dc808886e3, 0x4006045cee684422],
            ),
            (
                "short",
                None,
                "CH1: record too short (999 points)",
                [N, N, N],
                [0x3e44d58646a686e9, 0x418133dc808886e3, 0x4006045cee684422],
            ),
            (
                "short frame",
                None,
                "CH1: record too short (999 points)",
                [N, N, N],
                [0x3e44d58646a686e9, 0x418133dc808886e3, 0x4006045cee684422],
            ),
            (
                "dt 0",
                None,
                "CH1: no periodic edge found (square wave from a pulse generator?)",
                [N, N, N],
                [0x3e44d58646a686e9, 0x418133dc808886e3, 0x4006045cee684422],
            ),
            ("no record", None, "", [N, N, N], [0x3e44d58646a686e9, 0x418133dc808886e3, 0x4006045cee684422]),
            ("ref dt 0", None, "", [N, N, N], [N, N, N]),
            ("ref short", None, "", [N, N, N], [N, N, N]),
            (
                "hint",
                Some([0x3dd5a657dbd48020, 0x400625a74e1cc9a5, 0x41f08defec2b60c5, 0x41ec625b56eead20, 125]),
                "1.03 GHz at 1 GSa/s, 8.19k points, picture step 1.95 ps",
                [0x3dd5a657dbd48020, 0x41f08defec2b60c5, 0x400625a74e1cc9a5],
                [N, N, N],
            ),
        ];
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        ui.refs[0] = Some(RefWave::test(square(3000, 61.1), 2e-9, 0.0));
        let frame = square(8192, 37.3);
        let screen = square(2000, 50.7);
        let mut seen = Vec::new();
        for (name, rec) in [
            ("raw", Some(record(screen.clone(), 1e-9, Some((frame.clone(), 1e-9))))),
            ("fallback", Some(record(screen.clone(), 1e-9, None))),
            ("empty frame", Some(record(screen.clone(), 1e-9, Some((Vec::new(), 1e-9))))),
            ("frame dt 0", Some(record(screen.clone(), 1e-9, Some((frame.clone(), 0.0))))),
            ("short", Some(record(square(999, 50.7), 1e-9, None))),
            ("short frame", Some(record(screen.clone(), 1e-9, Some((square(999, 37.3), 1e-9))))),
            ("dt 0", Some(record(screen.clone(), 0.0, None))),
            ("no record", None),
        ] {
            seen.push((name, observe(&mut ui, rec)));
        }
        ui.refs[0] = Some(RefWave::test(square(3000, 61.1), 0.0, 0.0));
        seen.push(("ref dt 0", observe(&mut ui, None)));
        ui.refs[0] = Some(RefWave::test(square(999, 61.1), 2e-9, 0.0));
        seen.push(("ref short", observe(&mut ui, None)));
        ui.refs[0] = None;
        ui.m.bw_hint = 1.02e9;
        seen.push(("hint", observe(&mut ui, Some(record(screen, 1e-9, Some((frame, 1e-9)))))));
        assert_eq!(seen.len(), BASELINE.len());
        for ((name, (page, info, ch, re)), want) in seen.iter().zip(BASELINE) {
            assert_eq!((*name, *page, info.as_str(), *ch, *re), want, "{name}");
        }
        assert_eq!(ui.fact_bandwidth("BAND", &[]), Err(()));
        assert_eq!(ui.fact_bandwidth("RISE", &[WaveId::Ch(0), WaveId::Ch(1)]), Err(()));
    }

    /// A 10M-point record goes to the thread as the frame's `Arc`: the frame loop measures nothing and copies no
    /// sample.
    #[test]
    fn a_deep_record_is_folded_off_the_frame_loop() {
        let mut ui = crate::ui::testkit::demo_ui();
        let (worker, jobs, _results) = Worker::manual();
        ui.azr.bw_bg.worker = Some(worker);
        let rec = record(square(2000, 50.7), 1e-9, Some((vec![0.0; 10_000_000], 1e-9)));
        let frame = &rec.raw.as_ref().unwrap().frame;
        TOUCHED.with(|t| t.set((0, 0)));
        ui.bw_update(&rec);
        let job = jobs.try_recv().expect("the record went to the thread");
        assert!(matches!(&job.src, MeasSrc::Frame(f, 0, 0, 10_000_000) if Arc::ptr_eq(f, frame)));
        assert!(job.dt == 1e-9 && job.key == ui.bw_key(&rec, 0));
        // a record that comes while the fold is out waits for the next update
        ui.now += 1.0;
        ui.bw_update(&rec);
        assert!(jobs.try_recv().is_err() && ui.azr.bw_bg.busy());
        assert_eq!(TOUCHED.with(std::cell::Cell::get), (0, 0), "no measurement on the frame loop");
        assert!(ui.azr.bw.is_none());
    }

    /// The fold of the thread is the one the frame loop made; while the next is out the last one stays shown
    /// (`updating`), a fold of settings no longer in force is dropped, and a setting of the test cancels the fold out.
    #[test]
    fn a_stale_fold_is_dropped_and_the_last_one_stays() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (worker, jobs, results) = Worker::manual();
        ui.azr.bw_bg.worker = Some(worker);
        let frame = square(8192, 37.3);
        let rec = record(square(2000, 50.7), 1e-9, Some((frame.clone(), 1e-9)));
        let inline = bandwidth::measure(&frame, 1e-9, 0.0, 500, || false).unwrap().unwrap().response;
        ui.bw_update(&rec);
        results.send(run(jobs.try_recv().unwrap())).unwrap();
        ui.bw_poll();
        let rise = |ui: &Ui| ui.azr.bw.as_ref().map(|r| (r.rise.to_bits(), r.edge_at));
        assert_eq!(rise(&ui), Some((inline.rise.to_bits(), inline.edge_at)));
        assert_eq!(ui.azr.bw_info, "26.8 MHz at 1 GSa/s, 8.19k points, picture step 74.6 ps");
        // the same record again: it is the one shown, no other fold
        ui.bw_update(&rec);
        assert!(jobs.try_recv().is_err() && !ui.azr.bw_bg.busy());
        // a new record: throttled within half a second, then its fold goes out with the last result shown
        let rec = record(square(2000, 50.7), 1e-9, Some((frame.clone(), 1e-9)));
        ui.now += 0.4;
        ui.bw_update(&rec);
        assert!(jobs.try_recv().is_err());
        ui.now += 0.2;
        ui.bw_update(&rec);
        let job = jobs.try_recv().unwrap();
        assert!(ui.azr.bw_bg.busy() && rise(&ui).is_some(), "updating");
        // the hardware settings moved meanwhile: the next poll cancels the fold out, its result is dropped and the
        // last one stays
        ui.m.hw_stamp += 1;
        ui.bw_poll();
        assert!(job.stop.load(Ordering::Relaxed) && ui.azr.bw_bg.want.is_none());
        let mut stale = Done { key: job.key.clone(), n: 0, dt: job.dt, out: Ok(None) };
        assert_eq!(run(job).out, Err(Cancelled), "stopped at its first checkpoint");
        stale.out = Ok(Some(bandwidth::measure(&frame, 1e-9, 0.0, 500, || false).unwrap().unwrap()));
        stale.out.as_mut().unwrap().as_mut().unwrap().response.rise = 1.0;
        results.send(stale).unwrap();
        ui.bw_poll();
        assert_eq!(rise(&ui), Some((inline.rise.to_bits(), inline.edge_at)));
        // a setting of the test while a fold is out: the fold is cancelled and dropped, the page starts again
        ui.now += 1.0;
        ui.bw_update(&rec);
        let job = jobs.try_recv().unwrap();
        assert!(job.key.stamp == ui.m.hw_stamp);
        ui.adjust(Item::BwBins, 1);
        assert!(job.stop.load(Ordering::Relaxed));
        results.send(run(job)).unwrap();
        ui.bw_poll();
        assert!(ui.azr.bw.is_none() && ui.azr.bw_bg.want.is_none() && ui.azr.bw_bg.shown.is_none());
    }

    /// The rise time the page shows, and that a fold of `v` at 1 GSa/s gives with the page's settings.
    fn shown_rise(ui: &Ui) -> Option<f64> {
        ui.azr.bw.as_ref().map(|r| r.rise)
    }

    fn rise_of(v: &[f32]) -> f64 {
        bandwidth::measure(v, 1e-9, 0.0, 500, || false).unwrap().unwrap().response.rise
    }

    /// Record A is out, B comes meanwhile, A finishes and no record follows (STOP, end of Single): B goes out once the
    /// thread is free, A stays shown as `updating` until then, and the page then shows B.
    #[test]
    fn the_newest_record_is_folded_when_no_record_follows() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (worker, jobs, results) = Worker::manual();
        ui.azr.bw_bg.worker = Some(worker);
        let (a, b) = (square(8192, 37.3), square(8192, 61.1));
        let (rise_a, rise_b) = (rise_of(&a), rise_of(&b));
        assert!((rise_a - rise_b).abs() > 0.1 * rise_a, "{rise_a} {rise_b}");
        ui.bw_update(&record(square(2000, 50.7), 1e-9, Some((a, 1e-9))));
        let job_a = jobs.try_recv().unwrap();
        ui.now += 0.1;
        let rec_b = record(square(2000, 50.7), 1e-9, Some((b, 1e-9)));
        ui.bw_update(&rec_b);
        assert!(jobs.try_recv().is_err(), "the thread is busy");
        results.send(run(job_a)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_a));
        assert!(ui.azr.bw_bg.busy(), "A is shown as updating: B waits");
        let mut job_b = None;
        for _ in 0..20 {
            ui.now += 0.05;
            ui.bw_poll();
            if let Ok(job) = jobs.try_recv() {
                assert!(job_b.is_none(), "one fold of B");
                job_b = Some(job);
            }
        }
        let job_b = job_b.expect("B went out without another record");
        assert!(job_b.key == ui.bw_key(&rec_b, 0));
        results.send(run(job_b)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_b));
        assert!(!ui.azr.bw_bg.busy());
        // the same record again (STOP): no other fold
        ui.now += 1.0;
        ui.bw_update(&rec_b);
        ui.bw_poll();
        assert!(jobs.try_recv().is_err());
    }

    /// B comes within half a second of A's fold while the thread is free: it waits for the cadence, then goes out
    /// without another record, and the page shows B. A screen record (no frame) of the same settings is a fold of its
    /// own: A's result is never taken for it.
    #[test]
    fn a_record_within_the_cadence_waits_and_goes_out_after_it() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (worker, jobs, results) = Worker::manual();
        ui.azr.bw_bg.worker = Some(worker);
        let (a, b) = (square(4000, 37.3), square(4000, 61.1));
        let (rise_a, rise_b) = (rise_of(&a), rise_of(&b));
        ui.bw_update(&record(a, 1e-9, None));
        let job_a = jobs.try_recv().unwrap();
        results.send(run(job_a)).unwrap();
        ui.now += 0.1;
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_a));
        ui.now += 0.1;
        ui.bw_update(&record(b, 1e-9, None));
        assert!(jobs.try_recv().is_err() && ui.azr.bw_bg.busy(), "throttled, B waits");
        ui.now += 0.2;
        ui.bw_poll();
        assert!(jobs.try_recv().is_err(), "still within half a second");
        ui.now += 0.2;
        ui.bw_poll();
        let job_b = jobs.try_recv().expect("B went out after the cadence");
        results.send(run(job_b)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_b));
        assert!(!ui.azr.bw_bg.busy());
    }

    /// A result without an edge keeps the cadence too: the next record waits half a second.
    #[test]
    fn a_record_without_an_edge_keeps_the_cadence() {
        let mut ui = crate::ui::testkit::demo_ui();
        let (worker, jobs, results) = Worker::manual();
        ui.azr.bw_bg.worker = Some(worker);
        ui.bw_update(&record(vec![0.0; 4000], 1e-9, None));
        results.send(run(jobs.try_recv().unwrap())).unwrap();
        ui.bw_poll();
        assert!(ui.azr.bw.is_none() && ui.azr.bw_bg.shown.is_some(), "{}", ui.azr.bw_info);
        ui.now += 0.1;
        ui.bw_update(&record(vec![0.0; 4000], 1e-9, None));
        assert!(jobs.try_recv().is_err(), "throttled after a result without an edge");
        ui.now += 0.5;
        ui.bw_poll();
        assert!(jobs.try_recv().is_ok());
    }

    /// The facts never measure more than their bound on the frame loop: a deep record is answered from the page's
    /// result of the same frame and settings without touching a sample, else it is unavailable; a record within the
    /// bound is measured here, within `FACTS_CHECKS`.
    #[test]
    fn the_facts_stay_within_their_bound_on_the_frame_loop() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (worker, jobs, results) = Worker::manual();
        ui.azr.bw_bg.worker = Some(worker);
        let touched = |ui: &Ui| {
            TOUCHED.with(|t| t.set((0, 0)));
            let rise = ui.fact_bandwidth("RISE", &[WaveId::Ch(0)]).unwrap();
            (rise, TOUCHED.with(std::cell::Cell::get))
        };
        // 10M points, no result of the page: unavailable, nothing measured
        ui.last[0] = Some(record(square(2000, 50.7), 1e-9, Some((vec![0.0; 10_000_000], 1e-9))));
        let (rise, seen) = touched(&ui);
        assert!(rise.is_nan() && seen == (0, 0), "{seen:?}");
        // the page's result of this frame: answered from it
        let rec = ui.last[0].take().unwrap();
        ui.bw_update(&rec);
        let job = jobs.try_recv().unwrap();
        let small = bandwidth::measure(&square(8192, 37.3), 1e-9, 0.0, 500, || false).unwrap();
        let page = small.as_ref().unwrap().response.rise;
        results.send(Done { key: job.key.clone(), n: 10_000_000, dt: 1e-9, out: Ok(small) }).unwrap();
        ui.bw_poll();
        ui.last[0] = Some(rec);
        let (rise, seen) = touched(&ui);
        assert!(rise.to_bits() == page.to_bits() && seen == (0, 0), "{seen:?}");
        // the same frame under other hardware settings, or another frame: not the page's, unavailable
        ui.m.hw_stamp += 1;
        assert_eq!(touched(&ui).1, (0, 0));
        assert!(touched(&ui).0.is_nan());
        ui.m.hw_stamp -= 1;
        ui.last[0] = Some(record(square(2000, 50.7), 1e-9, Some((vec![0.0; 10_000_000], 1e-9))));
        assert!(touched(&ui).0.is_nan());
        // at the bound: measured here, as many samples as the record has and within the checkpoints
        let edge = square(FACTS_SAMPLES, 37.3);
        ui.last[0] = Some(record(square(2000, 50.7), 1e-9, Some((edge.clone(), 1e-9))));
        let (rise, (samples, checks)) = touched(&ui);
        let want = bandwidth::measure(&edge, 1e-9, 0.0, 500, || false).unwrap().unwrap().response.rise;
        assert_eq!(rise.to_bits(), want.to_bits());
        assert!(samples == FACTS_SAMPLES && checks <= FACTS_CHECKS, "{samples} samples, {checks} checks");
        // one sample more: unavailable, nothing measured
        ui.last[0] = Some(record(square(2000, 50.7), 1e-9, Some((square(FACTS_SAMPLES + 1, 37.3), 1e-9))));
        assert_eq!(touched(&ui).1, (0, 0));
    }

    /// Both consumers fold the samples where the record and the ref slot keep them.
    #[test]
    fn bandwidth_borrows_the_retained_samples() {
        use std::ptr::eq;

        let mut ui = crate::ui::testkit::demo_ui();
        ui.refs[0] = Some(RefWave::test(square(3000, 61.1), 2e-9, 0.0));
        let (v, _) = ui.bw_samples(WaveId::Ref(0)).unwrap();
        assert!(eq(v, ui.refs[0].as_ref().unwrap().v.as_slice()));

        let raw = record(square(2000, 50.7), 1e-9, Some((square(8192, 37.3), 1e-9)));
        let (v, dt) = ui.bw_wave(&raw, 0);
        assert!(eq(v, raw.raw.as_ref().unwrap().frame.ch[0].as_slice()) && dt == 1e-9);
        let screen = record(square(2000, 50.7), 1e-9, None);
        assert!(eq(ui.bw_wave(&screen, 0).0, screen.ch[0].as_slice()));

        ui.last[0] = Some(raw);
        let (v, _) = ui.bw_samples(WaveId::Ch(0)).unwrap();
        let rec = ui.last[0].as_ref().unwrap();
        assert!(eq(v, rec.raw.as_ref().unwrap().frame.ch[0].as_slice()));
        ui.last[0] = None;
        assert!(ui.bw_samples(WaveId::Ch(0)).is_none());
        assert!(ui.bw_samples(WaveId::Ref(1)).is_none());
    }
}
