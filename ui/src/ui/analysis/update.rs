// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The per-record update of the analysers: the spectrum with its lines, Identify and the protocol watch, and power
//! analysis, run from `Ui::analyzer_update` on every captured sample of the window. A new analyser's computation is
//! called from `analyzer_update` through its page in `analysers.rs`. The live spectrum and the live power rows are
//! computed on the `analysis` thread (`background.rs`).

use super::*;
use crate::ui::magnetic::Taken;

/// A bus a finding names ("UART 115200 on CH3"), None for plain signals.
fn bus_name(f: &identify::Finding) -> Option<String> {
    use identify::SignalKind as K;
    let chs = f.channels.iter().map(|c| format!("CH{}", c + 1)).collect::<Vec<_>>().join("+");
    let what = match &f.kind {
        K::Uart { baud, .. } => format!("UART {:.0} Bd", baud),
        K::I2c { .. } => "I2C".to_string(),
        K::Spi { mode, .. } => format!("SPI mode {}", mode),
        K::Can { bitrate, .. } => format!("CAN {}", si_short(*bitrate, "b/s")),
        K::Lin { baud } => format!("LIN {:.0} Bd", baud),
        K::OneWire => "1-Wire".to_string(),
        K::Manchester { bitrate } => format!("Manchester {}", si_short(*bitrate, "b/s")),
        K::Video { .. } => "video".to_string(),
        _ => return None,
    };
    Some(format!("{} on {}", what, chs))
}

impl Ui {
    /// The strongest spectral line above DC.
    pub(in crate::ui) fn strongest_line(&self) -> Option<spectrum::Marker> {
        self.azr.peaks.iter().copied().max_by(|a, b| a.dbv.total_cmp(&b.dbv))
    }

    /// The spectrum is on the screen and its span is left to the signal.
    pub(super) fn spec_follows(&self) -> bool {
        let shown = self.m.view == AView::Spectrum
            || self.m.view == AView::Scope && matches!(self.m.pane, tables::PANE_SPECTRUM | tables::PANE_RESULTS);
        shown && self.m.spec_span == 0.0 && PANE_HARMS[self.m.spec_harm.min(PANE_HARMS.len() - 1)] > 0
    }

    /// Puts the lines into the order of the table: by frequency or by level.
    pub(in crate::ui) fn peaks_sort(&mut self) {
        self.azr.peak_rows.order(self.m.spec_sort != 0);
        if self.m.spec_sort == 0 {
            self.azr.peaks.sort_by(|a, b| a.f.total_cmp(&b.f));
        } else {
            self.azr.peaks.sort_by(|a, b| b.dbv.total_cmp(&a.dbv));
        }
    }

    /// The source exists: a channel that is on, or a ref that holds samples.
    pub(in crate::ui) fn wave_ready(&self, id: WaveId) -> bool {
        match id {
            WaveId::Ch(c) => c < NCH && self.m.ch[c].on,
            WaveId::Ref(i) => self.refs.get(i).and_then(|r| r.as_ref()).is_some_and(|r| r.v.len() >= 2 && r.dt > 0.0),
        }
    }

    fn wave_vpd(&self, id: WaveId) -> f64 {
        match id {
            WaveId::Ch(c) => self.m.ch[c.min(NCH - 1)].volts_per_div() as f64,
            WaveId::Ref(i) => self.refs.get(i).and_then(|r| r.as_ref()).map(|r| r.vpd as f64).unwrap_or(1.0),
        }
    }

    /// Frequency of the wave, for the spectrum's auto span. A ref is measured here, not from `ana`.
    fn wave_freq(&self, rec: &Record, id: WaveId) -> f64 {
        if let WaveId::Ch(c) = id {
            if c < NCH && self.m.ch[c].on {
                return self.meas_at(WaveId::Ch(c), Meas::Freq);
            }
        }
        let Some(s) = self.wave_samples(rec, id) else { return f64::NAN };
        oos_dsp::measure::analyze_min(&s.v, s.dt, 0.4 * self.wave_vpd(id)).get(Meas::Freq)
    }

    /// The spectrum of the source from the record: the view, or `pane` beside the waveform.
    pub(super) fn spectrum_update(&mut self, rec: &Record, pane: bool) {
        let id = self.m.spec_src;
        // deep records in Run: between the raw reads come min/max pairs; the spectrum and its averaging stay those of
        // the last raw record, as the measurements do (deepmeas.rs, compress.rs)
        if matches!(id, WaveId::Ch(_)) {
            let shown = rec.raw.as_ref().map(|r| &*r.frame);
            if crate::deepmeas::hold(&self.m, shown) || crate::compress::hold(&self.m, shown) {
                return;
            }
        }
        self.azr.spec_reason = None;
        let Some(s) = self.wave_samples(rec, id) else {
            self.azr.spec = None;
            self.azr.peaks.clear();
            self.azr.peak_rows.clear();
            self.spec_none();
            return;
        };
        if let Some(reason) = s.input.timing_problem().or_else(|| {
            // padding at the ends is no gap (`finite_span`): only a missing sample inside shifts the rest
            oos_dsp::math::finite_span(&s.v).is_none().then_some("FFT needs a record without missing samples")
        }) {
            self.azr.spec_reason = Some(reason);
            self.azr.spec = None;
            self.spec_restart();
            self.azr.wf = None;
            self.azr.peaks.clear();
            self.azr.peak_rows.clear();
            return;
        }
        let (v, dt, input) = (s.v, s.dt, s.input);
        let f1 = self.wave_freq(rec, id);
        let (mut center, mut span) = (self.m.spec_center, self.m.spec_span);
        if self.spec_follows() {
            // no frequency this record: the span stays
            self.azr.spec_stop =
                spectrum::auto_stop(f1, PANE_HARMS[self.m.spec_harm.min(PANE_HARMS.len() - 1)], self.azr.spec_stop);
            (center, span) = (self.azr.spec_stop / 2.0, self.azr.spec_stop);
        }
        let area = if pane { self.pane_rect() } else { self.plot.area };
        // Auto RBW: the finest the record allows (window ENBW / record time)
        let finest = spectrum::enbw(self.m.spec_win) / (v.len().max(1) as f64 * dt);
        let s = spectrum::Settings {
            center,
            span,
            rbw: if self.m.spec_rbw > 0.0 { self.m.spec_rbw } else { finest },
            window: self.m.spec_win,
            averaging: 16,
            trace: [
                spectrum::Trace::Normal,
                spectrum::Trace::Average,
                spectrum::Trace::MaxHold,
                spectrum::Trace::MinHold,
            ][self.m.spec_trace.min(3)],
            detector: spectrum::Detector::Peak,
            points: self.spec_box(area, pane).plot.w.max(100) as usize,
            ref_level_dbv: self.m.spec_ref as f64,
        };
        let key = background::Key { source: id, input, dt, settings: s, pane, distortion: self.m.spec_dist && !pane };
        self.spec_key(key);
        // live with the thread: measured there, shown when it is done (`analysis_poll`)
        let Some(v) = self.spec_to_background(key, v, f1) else { return };
        let sp = spectrum::analyze(&v, dt, &s, &mut self.azr.spec_avg);
        let dist = if key.distortion { spectrum::distortion(&v, dt, None, 10) } else { None };
        self.spec_show(sp, dist, f1, pane);
    }

    /// The spectrum `sp` (and distortion) of a record with fundamental `f1` as the analysers show it: the lines of the
    /// table, the waterfall, the limit check.
    pub(super) fn spec_show(
        &mut self,
        sp: spectrum::Spectrum,
        dist: Option<spectrum::Distortion>,
        f1: f64,
        pane: bool,
    ) {
        self.azr.peaks = spectrum::rank_lines(&sp, Some(f1), panes::PEAKS_MAX);
        self.peaks_sort();
        self.azr.peak_rows.update(self.m.spec_src, pane, &sp, &self.azr.peaks, self.now);
        if self.m.spec_wf && !pane {
            self.azr.wf.get_or_insert_with(|| spectrum::Waterfall::new(120)).push(&sp);
        }
        self.azr.dist = dist;
        if let Some(l) = &self.azr.limit {
            self.azr.limit_n += 1;
            if let Some(w) = spectrum::limit_check(&sp, l) {
                self.azr.limit_over += 1;
                if self.azr.limit_worst.is_none_or(|x| w.1 > x.1) {
                    self.azr.limit_worst = Some(w);
                }
            }
        }
        self.azr.spec = Some(sp);
    }

    pub(in crate::ui) fn identify_items(&self) -> Vec<Item> {
        let mut v = vec![Item::ProtoWatch];
        v.extend((0..self.azr.findings.len().min(8)).map(Item::IdFind));
        v
    }

    /// Protocol watch: every 2 s Identify in the screen window of the channels that are on; a bus that was
    /// not there before is announced, the findings are ready in the Identify menu.
    pub(in crate::ui) fn protocol_watch(&mut self) {
        if !self.azr.watch || self.now - self.azr.watch_t < 2.0 {
            return;
        }
        self.azr.watch_t = self.now;
        let Some(rec) = self.last[0].as_ref() else { return };
        let found = self.identify_record(rec);
        let buses: Vec<String> = found.iter().filter(|f| f.confidence >= 0.6).filter_map(bus_name).collect();
        for b in &buses {
            if !self.azr.watch_seen.contains(b) {
                self.toast(&format!("Protocol watch: {} found (Identify to apply)", b));
            }
        }
        self.azr.watch_seen = buses;
        self.azr.findings = found;
    }

    /// SCPI / MCP: Identify now, one finding per line ("CH1 Clock 1.000 kHz ... (90 %)").
    pub fn identify_text(&mut self) -> String {
        self.identify_now();
        self.azr
            .findings
            .iter()
            .map(|f| {
                format!(
                    "{} {} ({:.0} %)",
                    f.channels.iter().map(|c| format!("CH{}", c + 1)).collect::<Vec<_>>().join("+"),
                    f.summary,
                    f.confidence * 100.0
                )
            })
            .collect::<Vec<_>>()
            .join(";")
    }

    /// Identify on every captured sample of the channels that are on.
    pub(super) fn identify_now(&mut self) {
        let Some(rec) = self.last[0].as_ref() else {
            self.azr.findings.clear();
            return;
        };
        self.azr.findings = self.identify_record(rec);
        if self.azr.findings.is_empty() {
            self.toast("Identify: nothing found");
        }
    }

    fn identify_record(&self, rec: &Record) -> Vec<identify::Finding> {
        let mut dt = rec.dt;
        let ws: [&[f32]; NCH] = std::array::from_fn(|c| {
            if !self.m.ch[c].on || rec.ch[c].is_empty() {
                return &[][..];
            }
            // Prefer the captured samples in the window. The last selected channel sets the interval.
            let (samples, interval) = self.meas_slice(rec, c);
            dt = interval;
            samples
        });
        identify::identify(&ws, dt)
    }

    /// Trigger and decoder of an Identify finding.
    pub(super) fn apply_finding(&mut self, f: &identify::Finding) {
        use identify::{DecoderHint as D, TriggerHint as T};
        let m = &mut self.m;
        match f.trigger {
            T::Edge { source, level, rising, .. } => {
                (m.trig_type, m.trig_src, m.trig_level, m.slope) =
                    (TrigType::Edge, source, level, if rising { Slope::Rise } else { Slope::Fall });
            }
            T::PulseWidth { source, level, positive, less_than, greater_than } => {
                (m.trig_type, m.trig_src, m.trig_level) = (TrigType::Pulse, source, level);
                m.trig_pol = if positive { Pol::Pos } else { Pol::Neg };
                match (less_than, greater_than) {
                    (Some(t), _) => (m.trig_when, m.trig_t1) = (WhenKind::Lt, t as f32),
                    (None, Some(t)) => (m.trig_when, m.trig_t1) = (WhenKind::Gt, t as f32),
                    _ => {}
                }
            }
            T::Video { source, ntsc } => {
                (m.trig_type, m.trig_src) = (TrigType::Video, source);
                m.video_std = if ntsc { VideoStd::Ntsc } else { VideoStd::Pal };
            }
            T::None => {}
        }
        let nearest = |l: &[f64], x: f64| {
            l.iter().enumerate().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs())).map_or(0, |e| e.0)
        };
        let Some(d) = &f.decoder else { return };
        m.dec_on = true;
        match d {
            D::Uart { ch, baud, bits, parity, thr, .. } => {
                (m.dec_proto, m.dec_src, m.dec_bits, m.dec_parity, m.dec_thr) =
                    (Proto::UART, *ch, *bits, *parity, *thr);
                m.dec_baud = nearest(&crate::decode::BAUDS, *baud);
            }
            D::I2c { sda, scl, thr } => {
                (m.dec_proto, m.dec_src, m.dec_src2, m.dec_thr) = (Proto::I2C, *sda, *scl, *thr)
            }
            D::Spi { clk, data, cs, mode, bits, thr } => {
                (m.dec_proto, m.dec_src2, m.dec_cs, m.dec_mode, m.dec_bits, m.dec_thr) =
                    (Proto::SPI, *clk, *cs, *mode, *bits, *thr);
                m.dec_src = data.first().copied().unwrap_or(0);
            }
            D::Can { ch, bitrate, thr, invert } => {
                (m.dec_proto, m.dec_src, m.dec_thr, m.dec_canh) = (Proto::CAN, *ch, *thr, *invert);
                m.dec_canrate = nearest(&crate::decode::CAN_RATES, *bitrate);
            }
            D::Lin { ch, baud, thr } => {
                (m.dec_proto, m.dec_src, m.dec_thr) = (Proto::LIN, *ch, *thr);
                m.dec_baud = nearest(&crate::decode::BAUDS, *baud);
            }
            // modules since 0.1.13; Manchester's baud row is its option 0
            D::OneWire { ch, thr } => {
                if let Some(p) = Proto::from_key("OneWire") {
                    (m.dec_proto, m.dec_src, m.dec_thr) = (p, *ch, *thr);
                }
            }
            D::Manchester { ch, bitrate, thr } => {
                if let Some(p) = Proto::from_key("Manchester") {
                    (m.dec_proto, m.dec_src, m.dec_thr) = (p, *ch, *thr);
                    m.dec_opt[0] = nearest(&crate::decode::BAUDS, *bitrate) as u8;
                }
            }
        }
    }

    /// Recomputes the active analyser from the last record (every captured sample of the window).
    pub(in crate::ui) fn analyzer_update(&mut self) {
        self.analyzer_update_view(AnalyzerView::Panel);
    }

    /// Computes the requesting display's analyser; only the panel can end its spectrum view.
    pub(in crate::ui) fn analyzer_update_view(&mut self, display: AnalyzerView) {
        // a source that is off shows nothing: the first channel that is on takes over
        if let Some(on) = (0..NCH).find(|&c| self.m.ch[c].on) {
            for src in [&mut self.m.spec_src, &mut self.m.eye_src] {
                if let WaveId::Ch(c) = *src {
                    if !self.m.ch[c].on {
                        *src = WaveId::Ch(on);
                    }
                }
            }
        }
        // the second pane runs the spectrum beside the scope; the peak list of the Results pane needs it less often
        let beside = self.m.view == AView::Scope
            && self.pane_h() > 0
            && matches!(self.m.pane, tables::PANE_SPECTRUM | tables::PANE_RESULTS);
        if beside && self.m.pane == tables::PANE_RESULTS {
            if self.azr.spec.is_some() && (self.now - self.azr.spec_t).abs() < 0.5 {
                return;
            }
            self.azr.spec_t = self.now;
        }
        let view = if beside { AView::Spectrum } else { self.m.view };
        if matches!(display, AnalyzerView::Panel) && view != AView::Spectrum {
            // the panel spectrum is not shown: its rows start afresh when it comes back, as a new view does
            self.azr.peak_rows.clear();
        }
        if view == AView::Scope {
            return;
        }
        // A loaded ref is measured with the scope stopped or still waiting. Live channels still need a record.
        let rec = match self.last[0].clone() {
            Some(r) => r,
            None if super::analysers::of(view).is_some_and(|a| a.without_record(self)) => Self::blank_record(),
            None => return,
        };
        if let Some(a) = super::analysers::of(view) {
            a.update(self, &rec, beside);
        }
    }

    /// Voltage, current, input voltage and clock on the grid chosen by `take_waves`.
    fn power_inputs(taken: &Taken, mode: PowerMode) -> (&[f32], &[f32], &[f32], &[f32]) {
        let optional = |k: usize| taken.opt.get(k).and_then(Option::as_deref).unwrap_or_default();
        let (i, vin, clk) = match mode {
            PowerMode::Ripple => (optional(0), optional(1), &[][..]),
            PowerMode::Rail => (&[][..], optional(0), optional(1)),
            _ => (taken.v[1].as_slice(), &[][..], &[][..]),
        };
        (&taken.v[0], i, vin, clk)
    }

    /// Power analysis of the record: the rows of the page for its mode. The waves are taken here; a live update hands
    /// them to the thread (`background.rs`), every other one computes the rows at once.
    pub(super) fn power_update(&mut self, rec: &Record) {
        let mode = self.m.pw_mode;
        let (v_id, i_id) = (self.m.pw_v, self.m.pw_i);
        self.power_begin();
        let taken = match mode {
            PowerMode::Ripple => self.take_waves(rec, &[v_id], &[Some(i_id), self.m.pw_vin]),
            PowerMode::Rail => self.take_waves(rec, &[v_id], &[self.m.pw_vin, self.m.pw_clk]),
            _ => self.take_waves(rec, &[v_id, i_id], &[]),
        };
        let taken = match taken {
            Ok(t) => t,
            Err(id) => {
                self.power_show(vec![format!("{}: Switch on source in the menu", missing_wave(id))]);
                return;
            }
        };
        let input = Input {
            mode,
            taken,
            fline: self.m.line_hz(),
            fsw: self.m.switch_hz(),
            reference: self.m.pw_ref,
            v_name: self.wave_name(v_id),
            i_name: self.wave_name(i_id),
            i_amps: matches!(i_id, WaveId::Ch(c) if self.m.ch[c].unit == AmpUnit::A),
        };
        if let Some(input) = self.power_to_background(input) {
            self.power_show(power_rows(&input));
        }
    }
}

/// Everything the rows of the power page are computed from, owned, so the thread can take it.
pub(super) struct Input {
    mode: PowerMode,
    pub(super) taken: Taken,
    fline: Option<f64>,
    fsw: Option<f64>,
    reference: Option<f64>,
    v_name: String,
    i_name: String,
    /// the current source is a channel in amps
    i_amps: bool,
}

/// Why a power-quality page would show only zeros: the lines that say so (no signal, no current probe, no whole
/// cycle), or `None` when the numbers mean something.
fn power_quality_reason(input: &Input, v: &[f32], i: &[f32], q: &power::Quality) -> Option<Vec<String>> {
    let flat = |x: &[f32]| {
        let (lo, hi) = x
            .iter()
            .filter(|a| a.is_finite())
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(l, h), &a| (l.min(a), h.max(a)));
        !(hi - lo > 1e-9)
    };
    let Input { v_name, i_name, .. } = input;
    let mut why = Vec::new();
    if flat(v) {
        why.push(format!("No voltage: {v_name} shows no signal"));
    }
    if flat(i) {
        if input.i_amps {
            why.push(format!("No current: {i_name} reads 0 A, check the current probe"));
        } else {
            why.push(format!("No current probe set: {i_name} is not in amps"));
        }
    }
    if why.is_empty() && q.cycles == 0 {
        why.push("No whole cycle of the voltage in the record".into());
        why.push("Set the line frequency or a slower time base".into());
    }
    (!why.is_empty()).then_some(why)
}

/// The rows of the power page for its mode.
pub(super) fn power_rows(input: &Input) -> Vec<String> {
    let (v, i, vin, clk) = Ui::power_inputs(&input.taken, input.mode);
    let (dt, fline, fsw, reference) = (input.taken.dt, input.fline, input.fsw, input.reference);
    match input.mode {
        PowerMode::Quality => {
            let q = power::quality(v, i, dt, fline);
            match power_quality_reason(input, v, i, &q) {
                Some(why) => why,
                None => vec![
                    format!("Vrms {}   Irms {}", si(q.vrms, "V"), si(q.irms, "A")),
                    format!("P {}   S {}   Q {}", si(q.p_real, "W"), si(q.s_apparent, "VA"), si(q.q_reactive, "var")),
                    format!("PF {:.3}   phase {:.1}\u{b0}   f {}", q.pf, q.phase_deg, si(q.freq, "Hz")),
                    format!("crest V {:.2}   crest I {:.2}   {} cycles", q.crest_v, q.crest_i, q.cycles),
                ],
            }
        }
        PowerMode::Harmonics => {
            let h = power::harmonics(i, dt, None, 15);
            let mut out = vec!["Current harmonics vs. IEC 61000-3-2 class A".to_string()];
            out.extend(h.iter().map(|(n, a, lim, pass)| {
                format!(
                    "H{:<2} {:>10}  limit {:>10}  {}",
                    n,
                    si(*a, "A"),
                    if lim.is_finite() { si(*lim, "A") } else { "-".into() },
                    if *pass { "pass" } else { "FAIL" }
                )
            }));
            out
        }
        PowerMode::Switching => {
            let s = power::switching(v, i, dt, 10.0);
            vec![
                format!("E on {}   E off {}", si(s.e_on, "J"), si(s.e_off, "J")),
                format!("E cond {}   P avg {}", si(s.e_cond, "J"), si(s.p_avg, "W")),
                format!("dv/dt {} / {}", si(s.dvdt_rise, "V/s"), si(s.dvdt_fall, "V/s")),
                format!("di/dt {} / {}", si(s.didt_rise, "A/s"), si(s.didt_fall, "A/s")),
                format!("RDS(on) {}", si(s.rds_on, "\u{3a9}")),
                format!("{} transitions", s.transitions.len()),
            ]
        }
        PowerMode::Ripple => {
            let (pp, ac) = power::ripple(v);
            let (pk, tpk, i2t) = if i.is_empty() { (f64::NAN, f64::NAN, f64::NAN) } else { power::inrush(i, dt) };
            let fl = fline.unwrap_or_else(|| power::line_hz(v, dt));
            let fs = fsw.unwrap_or_else(|| power::switch_hz(v, dt));
            let line = power::tone_ripple(v, dt, fl);
            let sw = power::switching_ripple(v, dt, fs);
            let mut rows = vec![
                format!("Ripple {} pp   {} rms AC", si(pp, "V"), si(ac, "V")),
                format!("Line {}  {} pp  {} rms", si(fl, "Hz"), si(line.pp, "V"), si(line.rms, "V")),
                format!("Switch {}  {} pp  {} rms", si(fs, "Hz"), si(sw.pp, "V"), si(sw.rms, "V")),
                format!("Inrush peak {} at {}   I\u{b2}t {}", si(pk, "A"), si(tpk, "s"), si(i2t, "A\u{b2}s")),
            ];
            if !vin.is_empty() {
                rows.push(format!(
                    "Turn on {}   turn off {}",
                    si(power::turn_on_time(vin, v, dt), "s"),
                    si(power::turn_off_time(vin, v, dt), "s")
                ));
            }
            rows
        }
        PowerMode::Capacitance => {
            vec![format!("C {}", si(power::input_capacitance(v, i, dt), "F")), "The record is the turn-on event".into()]
        }
        PowerMode::Rail => {
            let r = power::rail(v, dt, reference, (!vin.is_empty()).then_some(vin), (!clk.is_empty()).then_some(clk));
            let refn = reference.map(|v| si(v, "V")).unwrap_or_else(|| "top".into());
            vec![
                format!("Overshoot {}   undershoot {}", si(r.overshoot, "V"), si(r.undershoot, "V")),
                format!("DC {}   turn-on max {}", si(r.dc, "V"), si(r.turn_on, "V")),
                format!("Reference {}", refn),
            ]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testkit::demo_ui;

    #[test]
    fn power_inputs_borrow_the_aligned_columns() {
        use std::ptr::eq;
        use PowerMode::*;

        let mut taken = Taken { t0: 0.0, dt: 1e-4, v: vec![vec![1.0; 8], vec![2.0; 8]], opt: vec![], moved: true };
        for mode in [Quality, Harmonics, Switching, Capacitance] {
            let (v, i, vin, clk) = Ui::power_inputs(&taken, mode);
            assert!(eq(v, taken.v[0].as_slice()), "{mode:?} voltage");
            assert!(eq(i, taken.v[1].as_slice()), "{mode:?} current");
            assert!(vin.is_empty() && clk.is_empty());
        }

        taken.v.truncate(1);
        taken.opt = vec![Some(vec![3.0; 8]), Some(vec![4.0; 8])];
        let first = taken.opt[0].as_deref().unwrap();
        let second = taken.opt[1].as_deref().unwrap();

        let (v, i, vin, clk) = Ui::power_inputs(&taken, Ripple);
        assert!(eq(v, taken.v[0].as_slice()));
        assert!(eq(i, first) && eq(vin, second) && clk.is_empty());

        let (v, i, vin, clk) = Ui::power_inputs(&taken, Rail);
        assert!(eq(v, taken.v[0].as_slice()));
        assert!(i.is_empty() && eq(vin, first) && eq(clk, second));

        taken.opt = vec![None, Some(Vec::new())];
        for mode in [Ripple, Rail] {
            let (_, i, vin, clk) = Ui::power_inputs(&taken, mode);
            assert!(i.is_empty() && vin.is_empty() && clk.is_empty(), "{mode:?}");
        }
    }

    #[test]
    fn power_rows_match_the_baseline() {
        use PowerMode::*;
        use WaveId::Ref;

        let mut ui = demo_ui();
        ui.m.view = AView::Power;
        ui.last[0] = None;
        (ui.m.pw_v, ui.m.pw_i) = (Ref(0), Ref(1));
        (ui.m.pw_vin, ui.m.pw_clk) = (Some(Ref(2)), Some(Ref(3)));
        (ui.m.pw_fline, ui.m.pw_fsw) = (128.0, 256.0);
        ui.m.pw_ref = Some(2.0);

        // Voltage and input start on a coarser grid than current and clock.
        let dt = 1.0 / 16_384.0;
        let v = (0..512).map(|k| if k % 64 < 32 { -2.0 } else { 4.0 }).collect();
        let i = (0..1024).map(|k| if (k + 16) % 128 < 64 { -0.5 } else { 1.0 }).collect();
        let vin = (0..512).map(|k| if k < 128 { 0.0 } else { 5.0 }).collect();
        let clk = (0..1024).map(|k| if k < 384 { 0.0 } else { 3.0 }).collect();
        ui.refs[0] = Some(RefWave::test(v, 2.0 * dt, 0.0));
        ui.refs[1] = Some(RefWave::test(i, dt, 0.0));
        ui.refs[2] = Some(RefWave::test(vin, 2.0 * dt, 0.0));
        ui.refs[3] = Some(RefWave::test(clk, dt, 0.0));

        let check = |ui: &mut Ui, mode, expected: &[&str]| {
            ui.m.pw_mode = mode;
            ui.analyzer_update();
            assert_eq!(ui.azr.power, expected, "{mode:?}");
        };

        // These are the complete rows from the same fixture before borrowing the aligned columns.
        check(
            &mut ui,
            Quality,
            &[
                "Vrms 3.14 V   Irms 791 mA",
                "P 1.41 W   S 2.48 VA   Q -2.04 var",
                "PF 0.568   phase -43.6°   f 128 Hz",
                "crest V 1.27   crest I 1.26   8 cycles",
            ],
        );
        check(
            &mut ui,
            Harmonics,
            &[
                "Current harmonics vs. IEC 61000-3-2 class A",
                "H1      675 mA  limit          -  pass",
                "H2     0.00 pA  limit     1.08 A  pass",
                "H3      225 mA  limit     2.30 A  pass",
                "H4     0.00 pA  limit     430 mA  pass",
                "H5      135 mA  limit     1.14 A  pass",
                "H6     0.00 pA  limit     300 mA  pass",
                "H7     96.9 mA  limit     770 mA  pass",
                "H8     0.00 pA  limit     230 mA  pass",
                "H9     75.6 mA  limit     400 mA  pass",
                "H10    0.00 pA  limit     184 mA  pass",
                "H11    62.1 mA  limit     330 mA  pass",
                "H12    0.00 pA  limit     153 mA  pass",
                "H13    52.8 mA  limit     210 mA  pass",
                "H14    0.00 pA  limit     131 mA  pass",
                "H15    46.0 mA  limit     150 mA  pass",
            ],
        );
        check(
            &mut ui,
            Switching,
            &[
                "E on -48.8 µJ   E off 1.55 mJ",
                "E cond 1.12 mJ   P avg 1.41 W",
                "dv/dt ---- V/s / ---- V/s",
                "di/dt ---- A/s / ---- A/s",
                "RDS(on) ---- Ω",
                "15 transitions",
            ],
        );
        check(
            &mut ui,
            Ripple,
            &[
                "Ripple 6.00 V pp   2.98 V rms AC",
                "Line 128 Hz  7.65 V pp  2.70 V rms",
                "Switch 256 Hz  0.00 pV pp  0.00 pV rms",
                "Inrush peak 1.00 A at 2.93 ms   I²t 39.1 mA²s",
                "Turn on 3.97 ms   turn off ---- s",
            ],
        );
        check(&mut ui, Capacitance, &["C 2.61 mF", "The record is the turn-on event"]);
        check(
            &mut ui,
            Rail,
            &["Overshoot 2.00 V   undershoot 4.00 V", "DC 1.00 V   turn-on max 4.00 V", "Reference 2.00 V"],
        );

        ui.refs[1] = None;
        check(
            &mut ui,
            Ripple,
            &[
                "Ripple 6.00 V pp   3.00 V rms AC",
                "Line 128 Hz  7.64 V pp  2.70 V rms",
                "Switch 256 Hz  0.00 pV pp  0.00 pV rms",
                "Inrush peak ---- A at ---- s   I²t ---- A²s",
                "Turn on 3.97 ms   turn off ---- s",
            ],
        );
        check(&mut ui, Quality, &["R2 is empty: Switch on source in the menu"]);

        ui.refs[2] = None;
        ui.m.pw_clk = None;
        ui.m.pw_ref = None;
        check(
            &mut ui,
            Ripple,
            &[
                "Ripple 6.00 V pp   3.00 V rms AC",
                "Line 128 Hz  7.64 V pp  2.70 V rms",
                "Switch 256 Hz  0.00 pV pp  0.00 pV rms",
                "Inrush peak ---- A at ---- s   I²t ---- A²s",
            ],
        );
        check(&mut ui, Rail, &["Overshoot 0 V   undershoot 6.00 V", "DC 1.00 V   turn-on max 4.00 V", "Reference top"]);

        ui.refs[0] = None;
        check(&mut ui, Rail, &["R1 is empty: Switch on source in the menu"]);
    }
}
