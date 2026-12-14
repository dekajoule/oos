// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The mask test in the FPGA (`mask.hw = on` in system.conf, docs/fork/hwmask.md): the software mask in the table of
//! the mask unit, its counters in the mask statistics. The software test stays the fallback and the reference: it runs
//! on every full record that still reaches the UI, and alone where the hardware cannot test.

use super::*;
use crate::board::{MaskRead, MaskWant};

/// The mask unit as the screen keeps it (ADR 0062).
#[derive(Default)]
pub(super) struct Unit {
    /// the mask in the columns of the hardware table (`mask_cols_update`)
    pub cols: Option<(Vec<f32>, Vec<f32>)>,
    /// the latest counters of the unit
    pub read: Option<MaskRead>,
    /// raised to clear the counters
    pub clear: u64,
    /// the acquisition thread dropped the mask/zone unit for the current settings after it stalled the acquisition:
    /// why (`Shared::unit_blocked`); the software test and filter take over. The zone trigger reads it too
    pub blocked: Option<String>,
}

impl Ui {
    /// The mask test runs in the hardware: enabled on this board, live hardware frames, the mask on and built, its
    /// channel acquired. The fast display path then stays on.
    pub(super) fn mask_hw_active(&self) -> bool {
        board().mask_hw()
            && self.src.is_hw()
            && self.m.mask_on
            && self.mask_sw.mask.is_some()
            && self.mask_unit.cols.is_some()
            && self.m.ch[self.m.mask_src].on
            && self.mask_unit.blocked.is_none()
    }

    /// Takes the stall guard's verdict (`Shared::unit_blocked`); a new block is shown once.
    pub(super) fn unit_blocked_poll(&mut self) {
        let b = self.src.hw_unit_blocked();
        if b.is_some() && self.mask_unit.blocked.is_none() {
            self.toast("Mask/zone hardware stalled the acquisition: software test");
        }
        self.mask_unit.blocked = b;
    }

    /// The table columns of the mask (`Mask::columns`), after every new mask.
    pub(super) fn mask_cols_update(&mut self) {
        self.mask_unit.cols = self.mask_sw.mask.as_ref().map(|m| m.columns(crate::board::MASK_COLUMNS));
    }

    /// Hands the mask test to the acquisition thread and takes its latest counters; a new failure stops the
    /// acquisition when "stop on fail" is set. A reading of settings the UI has left becomes the baseline but stops
    /// nothing: the counters are cumulative across a settings change, so a failure of a batch of the old settings is
    /// still in the first reading of the new ones and is not new against it.
    pub(super) fn mask_hw_poll(&mut self) {
        self.unit_blocked_poll();
        let want = if self.mask_hw_active() {
            self.mask_unit.cols.as_ref().map(|(lo, hi)| MaskWant {
                ch: self.m.mask_src,
                lo: lo.clone(),
                hi: hi.clone(),
                stop: self.m.mask_stop,
                clear: self.mask_unit.clear,
            })
        } else {
            None
        };
        let Some((r, current)) = self.src.hw_mask(want) else { return };
        if current
            && mask_stops(self.mask_unit.read, r, self.m.mask_src)
            && self.m.mask_stop
            && self.m.run == RunState::Run
        {
            self.m.run = RunState::Stop;
            self.toast("Mask failed: stopped");
        }
        self.mask_unit.read = r;
    }

    /// (passed, failed) of the mask statistics: the hardware counters while the hardware tests, else the software
    /// test's.
    pub(crate) fn mask_counts(&self) -> (u64, u64) {
        match self.mask_unit.read.filter(|r| r.ch == self.m.mask_src && self.mask_hw_active()) {
            Some(r) => (r.frames.saturating_sub(r.fails), r.fails),
            None => (self.mask_sw.pass, self.mask_sw.fail),
        }
    }

    /// Clears the mask statistics, the hardware counters with them.
    pub(crate) fn mask_counts_reset(&mut self) {
        self.mask_sw.pass = 0;
        self.mask_sw.fail = 0;
        self.mask_unit.clear += 1;
    }

    /// Fork, `:SYSTem:DEBug:MASK?`: the mask unit's raw counters and slot next to the software test and the frame
    /// counters of the pipeline (docs/fork/hwmask.md).
    pub fn mask_debug_text(&self) -> String {
        let (acq, used, _) = crate::board::pipe::counters().read();
        let sw = format!(
            "sw_pass={},sw_fail={},acquired={},used={},records={}",
            self.mask_sw.pass, self.mask_sw.fail, acq, used, self.counts.records
        );
        let Some(r) = self.mask_unit.read else {
            return format!(
                "off,enabled={},active={},blocked={},{}",
                board().mask_hw() as u8,
                self.mask_hw_active() as u8,
                self.mask_unit.blocked.is_some() as u8,
                sw
            );
        };
        format!(
            "ch={},slot={},ctrl={:#010x},frames_lo={:#010x},frames_hi={:#010x},fails_lo={:#010x},fails_hi={:#010x},frames={},fails={},n={},{}",
            r.ch + 1,
            r.slot,
            r.ctrl,
            r.raw[0],
            r.raw[1],
            r.raw[2],
            r.raw[3],
            r.frames,
            r.fails,
            r.n,
            sw
        )
    }
}

impl Ui {
    /// Fork, `:SYSTem:DEBug:MASK:COLumns? a,b`: per column a..=b of the loaded table its limits and enables, and the
    /// lowest and highest code of the newest raw record's samples in that column under the current mapping, with the
    /// columns that would fail. The hardware itself has no per-column result; this is the software's view of the same
    /// table and samples (docs/fork/hwmask.md "Sweep").
    pub fn mask_columns_text(&self, a: usize, b: usize) -> String {
        let Some(r) = self.mask_unit.read else { return "off".into() };
        let Some(t) = self.src.hw_mask_table() else { return "no table".into() };
        let frame = self.last[0].as_ref().and_then(|x| x.raw.as_ref()).map(|x| x.frame.clone()).filter(|f| !f.envelope);
        let samples: &[f32] = frame.as_ref().map_or(&[], |f| &f.ch[r.ch][..]);
        let (cols, per) = board().mask_layout(r.points, r.chans);
        columns_view(
            &t[..cols.min(t.len())],
            samples,
            per,
            |v| board().mask_code(v as f64, r.scale, r.offset, r.gain),
            a,
            b,
        )
    }
}

/// Columns a..=b of `table` against `samples` (`per` samples per column, `code` the 8-bit code of a sample): per
/// column `c:lo-hi/<lo en><hi en>:min-max`, a `!` where a sample is below an enabled lower or above an enabled upper
/// limit; first the count and the first failing columns.
fn columns_view(table: &[[u8; 4]], samples: &[f32], per: f64, code: impl Fn(f32) -> f64, a: usize, b: usize) -> String {
    let b = b.min(table.len().saturating_sub(1));
    let mut fails = Vec::new();
    let mut rows = Vec::new();
    for c in a..=b {
        let [lo, hi, le, he] = table[c];
        let (k0, k1) =
            (((c as f64 * per) as usize).min(samples.len()), (((c + 1) as f64 * per) as usize).min(samples.len()));
        let (mn, mx) = samples[k0..k1]
            .iter()
            .filter(|v| v.is_finite())
            .map(|&v| code(v).floor())
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(x), b.max(x)));
        let fail = mn.is_finite() && ((le == 1 && mn < lo as f64) || (he == 1 && mx > hi as f64));
        if fail {
            fails.push(c);
        }
        rows.push(format!("{}:{}-{}/{}{}:{}-{}{}", c, lo, hi, le, he, mn, mx, if fail { "!" } else { "" }));
    }
    let first: Vec<String> = fails.iter().take(8).map(|c| c.to_string()).collect();
    format!(
        "cols={}-{},samples={},per={:.1},fail={},first={};{}",
        a,
        b,
        samples.len(),
        per,
        fails.len(),
        first.join(" "),
        rows.join(";")
    )
}

/// A new reading `now` after `before` shows a new failure on channel `src` (a cleared counter is none).
fn mask_stops(before: Option<MaskRead>, now: Option<MaskRead>, src: usize) -> bool {
    let Some(n) = now.filter(|r| r.ch == src) else { return false };
    match before.filter(|b| b.ch == src) {
        Some(b) if b.n == n.n => false,
        Some(b) => n.fails > b.fails,
        None => n.fails > 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rd(ch: usize, fails: u64, n: u64) -> Option<MaskRead> {
        Some(MaskRead { ch, fails, frames: fails + 10, n, ..Default::default() })
    }

    #[test]
    fn a_new_failure_stops() {
        // (before, now, source) -> stop
        let cases = [
            (None, rd(0, 0, 1), 0, false),
            (None, rd(0, 2, 1), 0, true),
            (rd(0, 2, 1), rd(0, 2, 2), 0, false),
            (rd(0, 2, 1), rd(0, 3, 2), 0, true),
            // the same reading again
            (rd(0, 2, 1), rd(0, 2, 1), 0, false),
            // a cleared counter
            (rd(0, 5, 1), rd(0, 0, 2), 0, false),
            // another channel's reading
            (rd(1, 0, 1), rd(1, 3, 2), 0, false),
            (rd(1, 9, 1), rd(0, 1, 2), 0, true),
            (rd(0, 1, 1), None, 0, false),
        ];
        for (b, n, src, want) in cases {
            assert_eq!(mask_stops(b, n, src), want, "{:?} {:?}", b, n);
        }
    }

    // Break it catches: the mask unit's counters are cumulative across a trigger level or time base change, so a
    // failure counted in a batch of the old settings was still in the first reading of the new ones and stopped the
    // acquisition one batch later; or a new failure under the current settings no longer stopping it.
    #[test]
    fn a_failure_counted_under_settings_left_stops_nothing() {
        let shared: crate::board::HwShared = Default::default();
        let mut ui = crate::ui::testkit::demo_ui();
        ui.src = Source::Hw { shared: shared.clone(), seen: 0 };
        (ui.m.mask_src, ui.m.mask_stop, ui.m.run) = (0, true, RunState::Run);
        let publish = |stamp: u64, read: Option<MaskRead>| {
            let mut g = shared.lock().unwrap();
            (g.stamp, g.readings_stamp, g.mask) = (1, stamp, read);
        };
        // the last reading under the old settings (stamp 0): 2 failures
        ui.mask_unit.read = rd(0, 2, 1);
        // the settings change (stamp 1); a batch still of the old ones counted a third failure
        publish(0, rd(0, 3, 2));
        ui.mask_hw_poll();
        assert_eq!(ui.m.run, RunState::Run, "a failure of the old settings stopped");
        // the first reading of the new settings still carries it
        publish(1, rd(0, 3, 3));
        ui.mask_hw_poll();
        assert_eq!(ui.m.run, RunState::Run, "the old failure in the first new reading stopped");
        // a new failure under the new settings stops
        publish(1, rd(0, 4, 4));
        ui.mask_hw_poll();
        assert_eq!(ui.m.run, RunState::Stop, "a new failure did not stop");
    }

    #[test]
    fn column_view_marks_the_failing_columns() {
        // 3 columns of 2 samples; code = volts * 10 + 100
        let t = [[90, 110, 1, 1], [90, 110, 1, 1], [90, 110, 0, 0]];
        let v = [0.0, 0.5, -2.0, 0.0, 5.0, -5.0];
        let s = columns_view(&t, &v, 2.0, |x| x as f64 * 10.0 + 100.0, 0, 9);
        assert_eq!(
            s,
            "cols=0-2,samples=6,per=2.0,fail=1,first=1;0:90-110/11:100-105;1:90-110/11:80-100!;2:90-110/00:50-150"
        );
        assert!(columns_view(&t, &[], 2.0, |x| x as f64, 0, 1).contains("fail=0"));
    }

    #[test]
    fn hardware_counts_while_the_hardware_tests() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.mask_sw.pass, ui.mask_sw.fail) = (7, 2);
        ui.mask_unit.read = rd(0, 4, 3);
        // the demo source is no hardware: the software counts
        assert!(!ui.mask_hw_active());
        assert_eq!(ui.mask_counts(), (7, 2));
        ui.mask_counts_reset();
        assert_eq!((ui.mask_counts(), ui.mask_unit.clear), ((0, 0), 1));
        assert!(ui.mask_debug_text().starts_with("ch=1,slot=0,ctrl=0x00000000,"), "{}", ui.mask_debug_text());
        ui.mask_unit.read = None;
        assert!(ui.mask_debug_text().starts_with("off,enabled=0,active=0,blocked=0,sw_pass=0"));
    }
}
