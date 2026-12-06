// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The Math FFT on the touch screen. A tap on its label selects it (`workspace_fft`); while it gives the axes of a
//! window (`fft_axis`: selected, in a window of its own, or with its menu open) the gestures there move it instead of
//! the time base and the channels: one finger its centre (horizontal) or its offset (vertical), two fingers its span
//! (horizontal, around the frequency under the fingers) or its scale (vertical).

use super::*;
use crate::math::MathCh;

impl Ui {
    /// A tap on the label of an FFT selects it, a second tap lets it go; true when the tap was on one.
    pub(super) fn fft_label_tap(&mut self, x: i32, y: i32) -> bool {
        for (row, k) in self.maths_here().into_iter().enumerate() {
            if self.m.math_ch(k).op != MathOp::Fft {
                continue;
            }
            let Some(label) = self.math_label(k) else { continue };
            if self.math_label_rect(row, &label).contains(x, y) {
                let again = self.workspace_fft() == Some(k);
                self.select_workspace_fft((!again).then_some(k));
                return true;
            }
        }
        false
    }

    /// `fft_axis` of the window whose rectangle is `area` (a pinch knows its area, not its window).
    pub(super) fn fft_axis_in(&mut self, area: Rect) -> Option<usize> {
        let keep = (self.plot.area, self.plot.cur_win);
        if let Some(w) = self.plot.wins.iter().position(|r| *r == area) {
            (self.plot.area, self.plot.cur_win) = (area, w);
        }
        let k = self.fft_axis();
        (self.plot.area, self.plot.cur_win) = keep;
        k
    }

    /// Makes FFT `k` the math channel the menu edits, so the menu shows what a gesture changes.
    pub(super) fn fft_select_for_edit(&mut self, k: usize) {
        if k != self.m.math_sel {
            self.m.math_select(k);
        }
    }

    /// The band of FFT `k` from `lo` Hz, `span` wide, moved (not narrowed) to stay within 0 and `top` Hz.
    fn fft_put_window(&mut self, k: usize, lo: f64, span: f64, top: f64) {
        self.fft_select_for_edit(k);
        let lo = lo.clamp(0.0, (top - span).max(0.0));
        self.m.fft_put(|c: &mut MathCh| c.fft_put_band(lo, lo + span));
        self.settings_changed();
    }

    /// Two fingers apart (`d` -1) or together (+1) along x: the next span of the 1-2-5 ladder from 10 Hz, the frequency
    /// at `fx` of the width staying under the fingers; a span reaching half the sample rate shows the whole band again.
    pub(super) fn fft_span_step(&mut self, k: usize, d: i32, fx: f32) {
        let Some(top) = self.math_fft_nyquist(k) else { return };
        let (lo, hi) = self.m.math_ch(k).fft_band(top);
        let ladder = decades(1, 10, false);
        let span = ladder_step(&ladder, hi - lo, d, ladder.len() - 1);
        if span >= top {
            self.fft_select_for_edit(k);
            self.m.fft_put(|c: &mut MathCh| c.fft_put_span(0.0));
            self.settings_changed();
            return;
        }
        let at = lo + (hi - lo) * f64::from(fx);
        self.fft_put_window(k, at - span * f64::from(fx), span, top);
    }

    /// The start of an FFT drag: its centre (the whole band taken as a span first) or its offset. False for another
    /// drag.
    pub(super) fn fft_start_drag(&mut self, drag: Drag) -> bool {
        let (Drag::FftCentre(k) | Drag::FftOffset(k)) = drag else { return false };
        self.fft_select_for_edit(k);
        let c = self.m.math_ch(k);
        let centre = match self.math_fft_nyquist(k) {
            Some(top) => {
                let (lo, hi) = c.fft_band(top);
                (lo + hi) / 2.0
            }
            None => c.center,
        };
        (self.touch.drag, self.touch.start_offset, self.touch.start_fft) = (drag, c.offset, centre);
        true
    }

    /// The finger `divs` divisions right of where it went down: the band moves left by as many divisions of its span.
    /// The whole band (Full) has nothing to move: it stays Full, following half the sample rate.
    pub(super) fn fft_drag_centre(&mut self, k: usize, start: f64, divs: f64) {
        if self.m.math_ch(k).span <= 0.0 {
            return;
        }
        let Some(top) = self.math_fft_nyquist(k) else { return };
        let (lo, hi) = self.m.math_ch(k).fft_band(top);
        let span = hi - lo;
        self.fft_put_window(k, start - divs * span / f64::from(HDIV) - span / 2.0, span, top);
    }

    /// The FFT's offset in divisions (down is positive, as the trace follows the finger).
    pub(super) fn fft_drag_offset(&mut self, k: usize, offset: f32) {
        self.fft_select_for_edit(k);
        self.m.math_offset = offset;
        self.settings_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The demo screen, stopped, with M1 an FFT of a 1 MSa/s record of CH1 (half the sample rate: 500 kHz).
    fn fft_ui() -> Ui {
        let mut u = crate::ui::testkit::fresh(false, 2);
        u.m.run = RunState::Stop;
        let mut rec = Ui::blank_record();
        rec.dt = 1e-6;
        rec.ch[0] = (0..4096).map(|i| (i as f32 * 0.3).sin()).collect();
        u.last[0] = Some(rec);
        for (c, ch) in u.m.ch.iter_mut().enumerate() {
            ch.on = c == 0;
        }
        (u.m.math, u.m.math_a) = (MathOp::Fft, 0);
        u
    }

    fn band(u: &Ui) -> (f64, f64) {
        u.m.math_ch(0).fft_band(u.math_fft_nyquist(0).unwrap())
    }

    /// A tap on the FFT's label selects it (white rim, its axes in a shared window), a second tap or a channel lets
    /// it go.
    #[test]
    fn a_tap_on_the_label_selects_the_fft() {
        let mut u = fft_ui();
        u.m.ch[1].on = true;
        assert_eq!(u.fft_axis(), None, "a channel shares the window");
        let r = u.math_label_rect(0, &u.math_label(0).unwrap());
        u.tap(r.x + r.w / 2, r.y + r.h / 2);
        assert_eq!((u.workspace_fft(), u.fft_axis()), (Some(0), Some(0)));
        u.tap(r.x + r.w / 2, r.y + r.h / 2);
        assert_eq!(u.workspace_fft(), None);
        u.select_workspace_fft(Some(0));
        u.select_workspace_source(WaveId::Ch(0));
        assert_eq!(u.workspace_fft(), None, "a channel selected");
    }

    /// Two fingers apart narrow the span along the 1-2-5 ladder around the frequency under them; together again
    /// they widen it, and a span reaching half the sample rate shows the whole band.
    #[test]
    fn a_pinch_steps_the_span_around_the_fingers() {
        let mut u = fft_ui();
        assert_eq!(band(&u), (0.0, 500e3));
        u.fft_span_step(0, -1, 0.5);
        let (lo, hi) = band(&u);
        assert!((hi - lo - 200e3).abs() < 1e-3 && ((lo + hi) / 2.0 - 250e3).abs() < 1e-3, "{lo} {hi}");
        u.fft_span_step(0, -1, 0.25);
        let (lo, hi) = band(&u);
        assert!((hi - lo - 100e3).abs() < 1e-3 && (lo + 0.25 * 100e3 - 200e3).abs() < 1e-3, "{lo} {hi}");
        u.fft_span_step(0, 1, 0.5);
        u.fft_span_step(0, 1, 0.5);
        assert_eq!(u.m.fft_span, 0.0, "the whole band again");
    }

    /// One finger along x moves the band by the divisions it moved, without leaving 0 .. half the sample rate.
    #[test]
    fn a_drag_moves_the_band_and_stops_at_its_ends() {
        let mut u = fft_ui();
        u.fft_put_window(0, 100e3, 50e3, 500e3);
        u.fft_drag_centre(0, 125e3, -2.0);
        assert_eq!(band(&u), (110e3, 160e3));
        u.fft_drag_centre(0, 125e3, 100.0);
        assert_eq!(band(&u), (0.0, 50e3));
    }

    /// Through the touch events: with the FFT selected, a finger along x moves its band, not the time base, and one
    /// along y its offset, not the channel's.
    #[test]
    fn a_finger_on_a_selected_fft_moves_the_fft() {
        let mut u = fft_ui();
        u.select_workspace_fft(Some(0));
        u.fft_put_window(0, 100e3, 50e3, 500e3);
        let (delay, offset) = (u.m.delay, u.m.ch[0].offset);
        let a = u.plot.area;
        let (x, y, div) = (a.x + a.w / 2, a.y + a.h / 2, a.w as f32 / HDIV);
        u.touch_ev(Phase::Down, x, y);
        u.touch_ev(Phase::Move, x - (2.0 * div) as i32, y);
        u.touch_ev(Phase::Up, x - (2.0 * div) as i32, y);
        let (lo, hi) = band(&u);
        assert!((lo - 110e3).abs() < 1e3 && (hi - lo - 50e3).abs() < 1.0, "{lo} {hi}");
        u.touch_ev(Phase::Down, x, y);
        u.touch_ev(Phase::Move, x, y + 40);
        u.touch_ev(Phase::Up, x, y + 40);
        assert!(u.m.math_offset > 0.0);
        assert_eq!((u.m.delay, u.m.ch[0].offset), (delay, offset), "time base and channel untouched");
    }

    /// Review of #744: a drag on the whole band leaves it whole (it followed half the sample rate no more after a fixed
    /// span), and of two FFTs in a window without a channel the selected one takes the gestures.
    #[test]
    fn the_whole_band_stays_whole_and_the_selected_fft_wins() {
        let mut u = fft_ui();
        u.fft_drag_centre(0, 250e3, 2.0);
        assert_eq!(u.m.fft_span, 0.0);
        u.m.ch[0].on = false;
        u.m.math_select(1);
        (u.m.math, u.m.math_a) = (MathOp::Fft, MATH_REF_BASE);
        u.m.math_select(0);
        assert_eq!(u.fft_axis(), Some(0), "no selection: the first FFT");
        u.select_workspace_fft(Some(1));
        assert_eq!(u.fft_axis(), Some(1));
    }

    /// A gesture changes a setting as the menu does (`settings_changed`): running, the picture is drawn again and the
    /// measurement statistics start over (review of #744).
    #[test]
    fn a_gesture_on_the_fft_is_a_change_of_settings() {
        let mut u = fft_ui();
        u.m.run = RunState::Run;
        u.fft_put_window(0, 100e3, 50e3, 500e3);
        for gesture in [0, 1, 2] {
            u.dirty_map = false;
            match gesture {
                0 => u.fft_drag_centre(0, 125e3, 1.0),
                1 => u.fft_drag_offset(0, 0.5),
                _ => u.fft_span_step(0, 1, 0.5),
            }
            assert!(u.dirty_map, "gesture {gesture}");
        }
    }
}
