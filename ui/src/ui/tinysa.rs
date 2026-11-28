// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! TinySA page: the trace of a TinySA Ultra spectrum analyser on a USB serial port (`crate::tinysa`), or a mirror of
//! its screen. The page needs no record of the acquisition. A worker thread owns the port: it opens the first TinySA it
//! finds when the first request comes, takes one sweep (ASCII `data 0` after the sweep is set) or one capture of the
//! screen (480 x 320, RGB565) a request, and answers on a channel the frame loop reads without waiting
//! (`tinysa_update`). A port that is missing or fails leaves its text in `State::err`, shown on the page; the worker
//! opens the port again at the next request. With Run on, the page asks again after a short pause: RBW / atten / LNA /
//! the sweep range are sent only when they change, so the Ultra is not flooded with the same setup every frame.
//!
//! Not verified on hardware by the tree's own tests: they run without a port. The client (`ui/system/src/tinysa.rs`)
//! was tried on a unit connected to a Mac.

use super::menu_text::on_off;
use super::*;
use crate::tinysa::{Sweep, CAPTURE_H, CAPTURE_W};
use std::sync::mpsc;

/// How soon (s) the page asks again after a sweep, a screen capture, or a failure. Sweeps used to re-ask every 0.1 s
/// and re-send RBW/atten/LNA/sweep each time; that overloaded the Ultra on USB CDC.
const AGAIN: f64 = 0.8;
const AGAIN_MIRROR: f64 = 2.0;
const RETRY: f64 = 3.0;

/// Front-end + sweep the worker last pushed to the TinySA (so unchanged Run cycles only read `data 0`).
#[derive(Clone, Copy, PartialEq)]
struct Applied {
    start_hz: f64,
    stop_hz: f64,
    points: usize,
    rbw_hz: f64,
    atten_db: i32,
    lna: bool,
}

/// What the worker is asked for.
enum Job {
    Sweep { start_hz: f64, stop_hz: f64, points: usize, rbw_hz: f64, atten_db: i32, lna: bool },
    Capture,
}

/// What the worker answers.
enum Reply {
    Sweep(Sweep),
    Capture(Vec<u8>),
    Failed(String),
}

#[derive(Default)]
pub struct State {
    /// the last sweep
    pub sweep: Option<Sweep>,
    /// the last capture of the TinySA's screen (RGB565, little-endian), and its pixels as the canvas takes them
    pub capture: Option<Vec<u8>>,
    shot: Vec<u32>,
    /// why the last request failed; empty when it did not
    pub err: String,
    jobs: Option<mpsc::Sender<Job>>,
    replies: Option<mpsc::Receiver<Reply>>,
    /// a request is out
    busy: bool,
    /// the time (`Ui::now`) before which Run asks for nothing
    next: f64,
}

/// The first TinySA on the host. A test run opens no port: the page fails soft there.
fn open() -> Result<crate::tinysa::TinySa, String> {
    if cfg!(test) {
        Err("no TinySA in a test run".into())
    } else {
        crate::tinysa::TinySa::open_first()
    }
}

/// The worker: opens the port at the first job, answers every job, closes the port after a failure.
fn worker(jobs: mpsc::Receiver<Job>, out: mpsc::Sender<Reply>) {
    let mut dev: Option<crate::tinysa::TinySa> = None;
    let mut applied: Option<Applied> = None;
    for job in jobs {
        if dev.is_none() {
            applied = None;
            match open() {
                Ok(d) => dev = Some(d),
                Err(e) => {
                    if out.send(Reply::Failed(e)).is_err() {
                        return;
                    }
                    continue;
                }
            }
        }
        let Some(d) = dev.as_mut() else { continue };
        let got = match job {
            Job::Sweep { start_hz, stop_hz, points, rbw_hz, atten_db, lna } => {
                let want = Applied { start_hz, stop_hz, points, rbw_hz, atten_db, lna };
                let setup = applied != Some(want);
                if setup {
                    // a refused front-end command must not stop the sweep
                    let _ = d.apply_front_end(rbw_hz, atten_db, lna);
                    match d.sweep_trace(start_hz, stop_hz, points) {
                        Ok(s) => {
                            applied = Some(want);
                            Ok(Reply::Sweep(s))
                        }
                        Err(e) => Err(e),
                    }
                } else {
                    // same setup: only pull the latest levels (one text command)
                    d.read_levels(start_hz, stop_hz).map(Reply::Sweep)
                }
            }
            Job::Capture => d.capture_rgb565().map(Reply::Capture),
        };
        let reply = match got {
            Ok(r) => r,
            Err(e) => {
                if let Some(d) = dev.as_mut() {
                    d.recover();
                }
                (dev, applied) = (None, None);
                Reply::Failed(e)
            }
        };
        if out.send(reply).is_err() {
            return;
        }
    }
}

/// The pixels of an RGB565 framebuffer (little-endian words) as `0x00rrggbb`.
fn rgb565_pixels(bytes: &[u8]) -> Vec<u32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| {
            let v = u16::from_le_bytes(*c) as u32;
            let (r, g, b) = ((v >> 11) & 0x1f, (v >> 5) & 0x3f, v & 0x1f);
            rgb((r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2))
        })
        .collect()
}

/// `src` (`sw` x `sh`) scaled to `dw` x `dh` by the nearest pixel.
fn scaled(src: &[u32], (sw, sh): (usize, usize), (dw, dh): (usize, usize)) -> Vec<u32> {
    let mut out = Vec::with_capacity(dw * dh);
    for y in 0..dh {
        let row = (y * sh / dh) * sw;
        out.extend((0..dw).map(|x| src[row + x * sw / dw]));
    }
    out
}

/// The ends of the level axis for a sweep, dBm: its range rounded out to 10 dB, at least 40 dB high.
fn level_range(levels: &[f32]) -> (f64, f64) {
    let (lo, hi) = levels
        .iter()
        .filter(|x| x.is_finite())
        .fold((f64::MAX, f64::MIN), |(l, h), &x| (l.min(x as f64), h.max(x as f64)));
    if lo > hi {
        return (-120.0, 0.0);
    }
    let (lo, hi) = ((lo / 10.0).floor() * 10.0 - 10.0, (hi / 10.0).ceil() * 10.0 + 10.0);
    if hi - lo < 40.0 {
        (hi - 40.0, hi)
    } else {
        (lo, hi)
    }
}

impl Ui {
    pub(super) fn tinysa_items(&self) -> Vec<Item> {
        use Item::*;
        vec![
            TinySaOn,
            TinySaRun,
            TinySaRefresh,
            TinySaStart,
            TinySaStop,
            TinySaPoints,
            TinySaRbw,
            TinySaAtten,
            TinySaLna,
            TinySaMirror,
        ]
    }

    pub(super) fn tinysa_kind(it: Item) -> Option<Kind> {
        Some(match it {
            Item::TinySaOn => Kind::Choice,
            Item::TinySaRefresh => Kind::Action,
            _ => return None,
        })
    }

    pub(super) fn tinysa_label(it: Item) -> Option<&'static str> {
        Some(match it {
            Item::Open(MenuId::TinySa) => "TinySA",
            Item::TinySaOn => "View",
            Item::TinySaRefresh => "Refresh",
            _ => return None,
        })
    }

    pub(super) fn tinysa_value(&self, it: Item) -> Option<String> {
        Some(match it {
            Item::TinySaOn => on_off(self.m.view == AView::TinySa),
            Item::TinySaRefresh => String::new(),
            _ => return None,
        })
    }

    pub(super) fn tinysa_options(&self, it: Item) -> Option<Vec<String>> {
        match it {
            Item::TinySaOn => Some(vec!["Off".into(), "On".into()]),
            _ => None,
        }
    }

    pub(super) fn tinysa_adjust(&mut self, it: Item, _d: i32) -> bool {
        match it {
            Item::TinySaOn => super::analysers::toggle_view(&mut self.m, AView::TinySa),
            _ => return false,
        }
        true
    }

    pub(super) fn tinysa_activate(&mut self, it: Item) -> bool {
        if it != Item::TinySaRefresh {
            return false;
        }
        self.tinysa_request();
        true
    }

    /// A setting of the page changed: Run asks again at once, with the new range or mode.
    pub(super) fn tinysa_changed(&mut self) {
        self.tinysa.next = 0.0;
    }

    /// Asks the worker for a sweep, or for the screen when it is mirrored; nothing while a request is out. The worker
    /// is started by the first request.
    pub(super) fn tinysa_request(&mut self) {
        let st = &mut self.tinysa;
        if st.busy {
            return;
        }
        let m = &self.m;
        let job = if m.tinysa_mirror {
            Job::Capture
        } else {
            Job::Sweep {
                start_hz: m.tinysa_start,
                stop_hz: m.tinysa_stop,
                points: m.tinysa_points,
                rbw_hz: m.tinysa_rbw,
                atten_db: m.tinysa_atten,
                lna: m.tinysa_lna,
            }
        };
        if st.jobs.is_none() {
            let (tx, rx) = mpsc::channel();
            let (out, replies) = mpsc::channel();
            std::thread::spawn(move || worker(rx, out));
            (st.jobs, st.replies) = (Some(tx), Some(replies));
        }
        let sent = st.jobs.as_ref().is_some_and(|tx| tx.send(job).is_ok());
        if sent {
            st.busy = true;
        } else {
            // the worker is gone: a new one at the next request
            (st.jobs, st.replies) = (None, None);
            st.err = "the TinySA thread stopped".into();
            st.next = self.now + RETRY;
        }
    }

    /// Takes what the worker answered, and with Run on the page shown, asks for the next sweep. Never waits.
    pub(super) fn tinysa_update(&mut self) {
        let got: Vec<Reply> = self.tinysa.replies.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        let now = self.now;
        let st = &mut self.tinysa;
        for r in got {
            st.busy = false;
            match r {
                Reply::Sweep(s) => (st.sweep, st.err, st.next) = (Some(s), String::new(), now + AGAIN),
                Reply::Capture(c) if c.len() >= CAPTURE_W * CAPTURE_H * 2 => {
                    (st.shot, st.err, st.next) = (rgb565_pixels(&c), String::new(), now + AGAIN_MIRROR);
                    st.capture = Some(c);
                }
                Reply::Capture(_) => (st.err, st.next) = ("short capture".into(), now + RETRY),
                Reply::Failed(e) => (st.err, st.next) = (e, now + RETRY),
            }
        }
        if self.m.view == AView::TinySa && self.m.tinysa_run && !st.busy && now >= st.next {
            self.tinysa_request();
        }
    }

    pub(super) fn draw_tinysa(&self, cv: &mut Canvas) {
        let a = self.plot.area;
        let st = &self.tinysa;
        cv.set_clip(a);
        let mut lines = Vec::new();
        if self.m.tinysa_mirror {
            if st.shot.len() >= CAPTURE_W * CAPTURE_H {
                self.draw_tinysa_screen(cv);
            } else {
                lines.push("No capture yet: press Refresh".to_string());
            }
        } else if let Some(sw) = st.sweep.as_ref().filter(|s| s.levels_dbm.len() >= 2) {
            lines.extend(self.draw_tinysa_trace(cv, sw));
        } else {
            lines.push("No sweep yet: press Refresh".to_string());
        }
        cv.no_clip();
        if !st.err.is_empty() {
            lines.push(st.err.clone());
        }
        if !lines.is_empty() {
            self.panel(cv, a.x + 8, a.y + 8, &lines, if st.err.is_empty() { TEXT } else { AMBER });
        }
    }

    /// The capture of the TinySA's screen, as large as the plot takes it, in the middle.
    fn draw_tinysa_screen(&self, cv: &mut Canvas) {
        let a = self.plot.area;
        let k = (a.w as f64 / CAPTURE_W as f64).min(a.h as f64 / CAPTURE_H as f64);
        let (w, h) = (((CAPTURE_W as f64 * k) as usize).max(1), ((CAPTURE_H as f64 * k) as usize).max(1));
        let px = scaled(&self.tinysa.shot, (CAPTURE_W, CAPTURE_H), (w, h));
        cv.image(Rect::new(a.x + (a.w - w as i32) / 2, a.y + (a.h - h as i32) / 2, w as i32, h as i32), &px, false);
    }

    /// The levels against the frequency, with a grid; returns the lines of the read-out.
    fn draw_tinysa_trace(&self, cv: &mut Canvas, sw: &Sweep) -> Vec<String> {
        let a = self.plot.area;
        let f = self.fonts();
        let (lo, hi) = level_range(&sw.levels_dbm);
        let (x0, x1) = (a.x + 8, a.x + a.w - 8);
        let (y0, y1) = (a.y + 8, a.y + a.h - 24);
        let span = (sw.stop_hz - sw.start_hz).max(1.0);
        let px = |hz: f64| x0 + ((hz - sw.start_hz) / span * (x1 - x0) as f64).round() as i32;
        let py = |dbm: f64| y1 - ((dbm - lo) / (hi - lo) * (y1 - y0) as f64).round() as i32;
        let step = if hi - lo > 80.0 { 20.0 } else { 10.0 };
        let mut level = (lo / step).ceil() * step;
        while level <= hi {
            let y = py(level);
            cv.hline(x0, x1, y, LINE);
            cv.text(&f.s, x0 + 2, y - 3, &format!("{:.0}", level), DIM);
            level += step;
        }
        for k in 0..=10 {
            let x = x0 + (x1 - x0) * k / 10;
            cv.vline(x, y0, y1, LINE);
            let text = si_short(sw.start_hz + span * k as f64 / 10.0, "Hz");
            if k < 10 && x + 2 + f.s.width(&text) <= a.x + a.w {
                cv.text(&f.s, x + 2, a.y + a.h - 6, &text, DIM);
            }
        }
        let shown: Vec<usize> = (0..sw.levels_dbm.len()).filter(|&i| sw.levels_dbm[i].is_finite()).collect();
        let pts: Vec<(i32, i32)> =
            shown.iter().map(|&i| (px(sw.freq_hz(i)), py((sw.levels_dbm[i] as f64).clamp(lo, hi)))).collect();
        for w in pts.windows(2) {
            cv.line(w[0].0, w[0].1, w[1].0, w[1].1, ACCENT);
        }
        let mut lines = vec![format!(
            "TinySA  {} .. {}  {} points",
            si_short(sw.start_hz, "Hz"),
            si_short(sw.stop_hz, "Hz"),
            sw.levels_dbm.len()
        )];
        if let Some(&i) = shown.iter().max_by(|&&i, &&j| sw.levels_dbm[i].total_cmp(&sw.levels_dbm[j])) {
            let (x, y) = (px(sw.freq_hz(i)), py((sw.levels_dbm[i] as f64).clamp(lo, hi)));
            cv.line(x - 5, y, x + 5, y, CURSOR);
            cv.line(x, y - 5, x, y + 5, CURSOR);
            lines.push(format!("peak {}  {:.1} dBm", si_short(sw.freq_hz(i), "Hz"), sw.levels_dbm[i]));
        }
        lines
    }
}

pub(super) struct TinySaPage;

impl super::analysers::Analyser for TinySaPage {
    fn view(&self) -> AView {
        AView::TinySa
    }

    fn feature(&self) -> (&'static str, &'static str) {
        ("tinysa", "TinySA")
    }

    fn name(&self) -> &'static str {
        "TinySA"
    }

    fn menu(&self) -> MenuId {
        MenuId::TinySa
    }

    fn scpi(&self) -> Option<&'static str> {
        Some("TINYsa")
    }

    fn without_record(&self, _ui: &Ui) -> bool {
        true
    }

    fn draw(&self, ui: &Ui, cv: &mut Canvas) {
        ui.draw_tinysa(cv);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb565_words_become_pixels() {
        // red, green, blue, white (little-endian words)
        let px = rgb565_pixels(&[0x00, 0xf8, 0xe0, 0x07, 0x1f, 0x00, 0xff, 0xff]);
        assert_eq!(px, vec![rgb(255, 0, 0), rgb(0, 255, 0), rgb(0, 0, 255), rgb(255, 255, 255)]);
    }

    #[test]
    fn scaling_keeps_the_corners() {
        let src = [1, 2, 3, 4];
        assert_eq!(scaled(&src, (2, 2), (4, 4))[0], 1);
        assert_eq!(scaled(&src, (2, 2), (4, 4))[15], 4);
        assert_eq!(scaled(&src, (2, 2), (1, 1)), vec![1]);
    }

    #[test]
    fn the_level_axis_is_at_least_forty_db() {
        assert_eq!(level_range(&[]), (-120.0, 0.0));
        let (lo, hi) = level_range(&[-60.0, -58.0]);
        assert!(hi - lo >= 40.0 && lo <= -60.0 && hi >= -58.0, "{lo} {hi}");
        let (lo, hi) = level_range(&[-100.0, -10.0]);
        assert!(lo <= -100.0 && hi >= -10.0);
    }

    /// With no TinySA the page shows why; it draws a sweep and a capture it was given.
    #[test]
    fn the_page_draws_a_sweep_a_capture_and_a_failure() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.set_analysis_view(AView::TinySa);
        let mut cv = Canvas::new(PANEL_W, PANEL_H);
        ui.render(&mut cv);
        // a request in a test run fails soft: no port is opened
        ui.activate(Item::TinySaRefresh);
        for _ in 0..400 {
            ui.step(1.0 / 30.0);
            if !ui.tinysa.err.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(ui.tinysa.err.contains("no TinySA"), "{:?}", ui.tinysa.err);
        ui.render(&mut cv);
        let levels = (0..450).map(|i| -90.0 + i as f32 / 9.0).collect();
        ui.tinysa.sweep = Some(Sweep { start_hz: 0.0, stop_hz: 9e8, levels_dbm: levels });
        ui.render(&mut cv);
        ui.m.tinysa_mirror = true;
        ui.tinysa.shot = vec![rgb(10, 20, 30); CAPTURE_W * CAPTURE_H];
        ui.render(&mut cv);
    }

    #[test]
    fn the_menu_toggles_the_view() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.adjust(Item::TinySaOn, 1);
        assert_eq!(ui.m.view, AView::TinySa);
        assert_eq!(ui.value(Item::TinySaOn), "On");
        ui.adjust(Item::TinySaOn, 1);
        assert_eq!(ui.m.view, AView::Scope);
    }
}
