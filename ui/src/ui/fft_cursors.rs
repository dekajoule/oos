// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The cursors on a Math FFT, and the multipurpose knobs on the cursors. An FFT selected by a tap on its label
//! (`workspace_fft`) is the cursors' source, as a channel tapped is: the vertical cursors read frequencies of its band,
//! the horizontal ones its level (dBV or Vrms), Track its level at the frequency. With the cursors on and the menu
//! closed, Multipurpose 1 moves the first cursor and Multipurpose 2 the second; a push switches between vertical and
//! horizontal cursors (Time and Volt; the pairs of XY), as the stock firmware does.

use super::*;

/// Screen fraction a knob step moves a cursor (before the knob's acceleration).
const KNOB_STEP: f32 = 1.0 / 250.0;

impl Ui {
    /// The FFT the cursors read: the one selected by a tap on its label.
    pub(super) fn cursor_fft(&self) -> Option<usize> {
        self.workspace_fft()
    }

    /// The window FFT `k` is drawn in.
    fn fft_area(&self, k: usize) -> Rect {
        if self.plot.wins.len() > 1 {
            self.plot.wins.get(self.math_win_of(k)).copied().unwrap_or(self.plot.area)
        } else {
            self.plot.area
        }
    }

    /// The frequency at a vertical cursor's fraction of the width (Hz), once the FFT has a record.
    fn fft_cursor_hz(&self, k: usize, frac: f32) -> Option<f64> {
        let (lo, hi) = self.m.math_ch(k).fft_band(self.math_fft_nyquist(k)?);
        Some(lo + (hi - lo) * f64::from(frac))
    }

    /// The level at a horizontal cursor's fraction of the height, in the FFT's unit.
    fn fft_cursor_level(&self, k: usize, frac: f32) -> f32 {
        let (step, centre, _) = Self::fft_vertical(&self.m.math_ch(k));
        centre + self.zoom_divs_at(self.fft_area(k), frac) * step
    }

    /// The FFT's level at `f` Hz, between its bins, in its unit.
    fn fft_level_at(&self, k: usize, f: f64) -> Option<f32> {
        let w = self.math_record(k).ok().flatten()?;
        let x = f / w.dt;
        let i = x.floor();
        if !(0.0..=w.v.len().checked_sub(1)? as f64).contains(&x) {
            return None;
        }
        let a = w.v[i as usize];
        let b = w.v.get(i as usize + 1).copied().unwrap_or(a);
        let db = a + (b - a) * (x - i) as f32;
        Some(if self.m.math_ch(k).vrms { 10f32.powf(db / 20.0) } else { db })
    }

    /// Where a Track mark stands on the FFT at a vertical cursor's fraction.
    pub(super) fn fft_cursor_mark_y(&self, k: usize, frac: f32) -> Option<i32> {
        let v = self.fft_level_at(k, self.fft_cursor_hz(k, frac)?)?;
        let (step, centre, _) = Self::fft_vertical(&self.m.math_ch(k));
        let a = self.fft_area(k);
        let (zoom, center) = self.zoom_vertical_transform(a);
        let ppy = a.h as f32 / VDIV;
        let cy = a.y as f32 + a.h as f32 / 2.0;
        Some((cy - ((v - centre) / step - center) * zoom * ppy).round() as i32)
    }

    /// The cursor read-outs on FFT `k`: frequencies, levels and their differences.
    pub(super) fn fft_cursor_values(&self, k: usize) -> Vec<(String, String)> {
        let vrms = self.m.math_ch(k).vrms;
        let level = |v: Option<f32>| match v {
            Some(v) if vrms => si(f64::from(v), "Vrms"),
            Some(v) => format!("{v:.2} dBV"),
            None => "----".into(),
        };
        // the difference of two levels in dB in either unit; a Vrms level of 0 or less has none
        let delta = |a: Option<f32>, b: Option<f32>| match a.zip(b) {
            Some((a, b)) if vrms && a > 0.0 && b > 0.0 => format!("{:.2} dB", 20.0 * (b / a).log10()),
            Some((a, b)) if !vrms => format!("{:.2} dB", b - a),
            _ => "----".into(),
        };
        let hz = |v: Option<f64>| v.map_or("----".into(), |v| si(v, "Hz"));
        let (fa, fb) = (self.fft_cursor_hz(k, self.m.cur_a), self.fft_cursor_hz(k, self.m.cur_b));
        let df = hz(fa.zip(fb).map(|(a, b)| b - a));
        let y = |frac: f32| Some(self.fft_cursor_level(k, frac));
        match self.m.cursor {
            CursorMode::Off => Vec::new(),
            CursorMode::Time => vec![("X1".into(), hz(fa)), ("X2".into(), hz(fb)), ("\u{394}X".into(), df)],
            CursorMode::Volt => {
                let (a, b) = (y(self.m.cur_a), y(self.m.cur_b));
                vec![("Y1".into(), level(a)), ("Y2".into(), level(b)), ("\u{394}Y".into(), delta(a, b))]
            }
            CursorMode::Track => {
                let at = |f: Option<f64>| f.and_then(|f| self.fft_level_at(k, f));
                let (a, b) = (at(fa), at(fb));
                vec![
                    ("X1".into(), hz(fa)),
                    ("Y1".into(), level(a)),
                    ("X2".into(), hz(fb)),
                    ("Y2".into(), level(b)),
                    ("\u{394}X".into(), df),
                    ("\u{394}Y".into(), delta(a, b)),
                ]
            }
            CursorMode::Xy => {
                let (a, b) = (y(self.m.cur_c), y(self.m.cur_d));
                vec![
                    ("X1".into(), hz(fa)),
                    ("X2".into(), hz(fb)),
                    ("Y1".into(), level(a)),
                    ("Y2".into(), level(b)),
                    ("\u{394}X".into(), df),
                    ("\u{394}Y".into(), delta(a, b)),
                ]
            }
        }
    }

    /// What the multipurpose knobs move while they move cursors (the cursors on, the menu closed): horizontal cursors
    /// (true) or vertical ones; None while they serve the menu. The arrows of the knobs show it (`leds`).
    pub(super) fn cursor_knobs_move_horizontal(&self) -> Option<bool> {
        let mode = self.m.cursor;
        (mode != CursorMode::Off && !self.menu_open)
            .then_some(mode == CursorMode::Volt || (mode == CursorMode::Xy && self.input.cursor_y))
    }

    /// A multipurpose knob with the cursors on and the menu closed: `first` (Multipurpose 1) moves the first cursor,
    /// the other the second, by `steps`; a push switches between vertical and horizontal cursors (Time and Volt, or
    /// the pairs of XY; Track has vertical ones only). False with the cursors off.
    pub(super) fn cursor_knob(&mut self, first: bool, push: bool, steps: i32) -> bool {
        let mode = self.m.cursor;
        if mode == CursorMode::Off {
            return false;
        }
        if push {
            match mode {
                CursorMode::Time => self.m.cursor = CursorMode::Volt,
                CursorMode::Volt => self.m.cursor = CursorMode::Time,
                CursorMode::Xy => self.input.cursor_y = !self.input.cursor_y,
                _ => {}
            }
            return true;
        }
        // vertical cursors move right on a turn clockwise, horizontal ones up (their fraction counts from the top)
        let horizontal = self.cursor_knobs_move_horizontal().unwrap_or(false);
        let d = steps as f32 * KNOB_STEP * if horizontal { -1.0 } else { 1.0 };
        let m = &mut self.m;
        let c = match (mode == CursorMode::Xy && self.input.cursor_y, first) {
            (true, true) => &mut m.cur_c,
            (true, false) => &mut m.cur_d,
            (false, true) => &mut m.cur_a,
            (false, false) => &mut m.cur_b,
        };
        *c = (*c + d).clamp(0.0, 1.0);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The knobs move one cursor each while the cursors are on and the menu closed; a push switches Time and Volt.
    #[test]
    fn the_multipurpose_knobs_move_the_cursors() {
        let mut u = crate::ui::testkit::fresh(false, 1);
        assert!(!u.cursor_knob(true, false, 1), "cursors off: the knobs keep their use");
        (u.m.cursor, u.m.cur_a, u.m.cur_b) = (CursorMode::Time, 0.3, 0.7);
        assert_eq!(u.leds() & 0x33000, (1 << 13) | (1 << 16), "vertical cursors: the left/right arrows");
        assert!(u.cursor_knob(true, false, 5) && u.cursor_knob(false, false, -5));
        assert!((u.m.cur_a - 0.32).abs() < 1e-6 && (u.m.cur_b - 0.68).abs() < 1e-6);
        assert!(u.cursor_knob(false, true, 0));
        assert_eq!(u.m.cursor, CursorMode::Volt);
        assert_eq!(u.leds() & 0x33000, (1 << 12) | (1 << 17), "horizontal cursors: the up/down arrows");
        u.cursor_knob(true, false, 5);
        assert!((u.m.cur_a - 0.30).abs() < 1e-6, "a horizontal cursor moves up on a turn clockwise");
        (u.m.cursor, u.m.cur_c) = (CursorMode::Xy, 0.5);
        u.cursor_knob(true, true, 0);
        u.cursor_knob(true, false, -10);
        assert!((u.m.cur_c - 0.54).abs() < 1e-6, "XY: the push gave the knobs the horizontal pair");
    }

    /// A selected FFT is the cursors' source: the badge says M1, and the cursors read Hz and dBV.
    #[test]
    fn a_selected_fft_is_the_cursor_source() {
        let mut u = crate::ui::testkit::fresh(false, 2);
        u.m.run = RunState::Stop;
        let mut rec = Ui::blank_record();
        rec.dt = 1e-6;
        rec.ch[0] = (0..4096).map(|i| (i as f32 * 0.3).sin()).collect();
        u.last[0] = Some(rec);
        (u.m.math, u.m.math_a) = (MathOp::Fft, 0);
        (u.m.cursor, u.m.cur_a, u.m.cur_b) = (CursorMode::Time, 0.1, 0.5);
        u.select_workspace_fft(Some(0));
        assert_eq!(u.cursor_badge().map(|b| b.0), Some("M1".into()));
        let v = u.fft_cursor_values(0);
        assert_eq!(v[0], ("X1".into(), si(50e3, "Hz")));
        assert_eq!(v[2], ("\u{394}X".into(), si(200e3, "Hz")));
        u.m.cursor = CursorMode::Volt;
        (u.m.cur_a, u.m.cur_b) = (0.0, 0.5);
        let v = u.fft_cursor_values(0);
        assert_eq!((v[0].1.as_str(), v[1].1.as_str(), v[2].1.as_str()), ("20.00 dBV", "-20.00 dBV", "-40.00 dB"));
        // in Vrms the levels read Vrms and their difference dB (review of #746)
        u.m.fft_put_unit(true);
        u.m.math_scale = math_scales().iter().position(|&x| (x - 0.1).abs() < 1e-9).unwrap();
        (u.m.cur_a, u.m.cur_b) = (0.0, 0.875);
        let v = u.fft_cursor_values(0);
        assert_eq!((v[0].1.as_str(), v[1].1.as_str(), v[2].1.as_str()), ("800 mVrms", "100.0 mVrms", "-18.06 dB"));
        u.select_workspace_source(WaveId::Ch(0));
        assert_eq!(u.cursor_badge().map(|b| b.0), Some("CH1".into()), "a channel takes the cursors back");
    }
}
