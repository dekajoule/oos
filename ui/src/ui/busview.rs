// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The Bus view pane: what a protocol module makes of its decoded packets (`protocols::Protocol::view`), for example
//! the devices on a bus and their last state, under the plot.

use super::*;
use crate::protocols::{Memory, Tone, View};

/// What the Bus view keeps for one decoder.
#[derive(Default)]
pub struct ViewSlot {
    /// the protocol the memory belongs to
    proto: Option<Proto>,
    /// last handled record counter and software history selection
    rec: Option<(u64, Option<usize>)>,
    /// acquisition sequence last fed, independent of the raw reread sequence
    fed_seq: Option<u64>,
    mem: Memory,
    view: Option<View>,
}

/// Heights of a decoder's head line (name and status), of a column title and of one text row: 30 / 22 / 20 px at the
/// normal text size, growing with the text.
fn heights(f: &crate::font::Fonts) -> (i32, i32, i32) {
    (f.sb.size + 18, f.sb.size + 10, f.s.size + 8)
}

impl Ui {
    /// The views of the enabled decoders, in decoder order. A pending decode keeps its last view until a later tick.
    pub(super) fn bus_views(&mut self) -> Vec<(String, View)> {
        let mut v = Vec::new();
        let rec = (self.counts.records, self.history.pos);
        let frame = self.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| &r.frame);
        let origin = frame.filter(|f| f.reread).and_then(|f| f.origin);
        let seq = frame.map(|f| origin.unwrap_or(f.seq));
        for k in 0..DECODERS {
            let m = self.m.dec_view(k);
            let module = m.dec_proto.module().filter(|_| self.m.dec_is_on(k));
            let Some(p) = module else {
                self.pn.view_slots[k] = ViewSlot::default();
                continue;
            };
            if self.pn.view_slots[k].proto != Some(m.dec_proto) {
                self.pn.view_slots[k] = ViewSlot { proto: Some(m.dec_proto), ..ViewSlot::default() };
            }
            if self.pn.view_slots[k].rec != Some(rec) {
                if origin.is_some() && self.pn.view_slots[k].fed_seq == origin && rec.1.is_none() {
                    self.pn.view_slots[k].rec = Some(rec);
                } else {
                    match self.decode_packets_of(&m) {
                        Err(super::reference_decode::COMPUTING) => {
                            if self.pn.view_slots[k].view.is_none() {
                                if let Some(mut view) = p.view(&[], &m.dec_opts(), &mut Memory::default()) {
                                    view.status = Some((super::reference_decode::COMPUTING.into(), Tone::Neutral));
                                    v.push((format!("D{} {}", k + 1, p.name()), view));
                                }
                            }
                        }
                        result => {
                            let pk = result.unwrap_or_default();
                            let slot = &mut self.pn.view_slots[k];
                            slot.view = p.view(&pk, &m.dec_opts(), &mut slot.mem);
                            slot.rec = Some(rec);
                            slot.fed_seq = seq;
                        }
                    }
                }
            }
            if let Some(view) = &self.pn.view_slots[k].view {
                v.push((format!("D{} {}", k + 1, p.name()), view.clone()));
            }
        }
        v
    }

    /// Forgets what the modules collected (Clear).
    pub(super) fn bus_views_clear(&mut self) {
        self.pn.view_slots = Default::default();
        self.pn.views.clear();
    }

    /// Height of the views: a head line per decoder, its tallest column under it.
    pub(super) fn bus_view_h(&self) -> i32 {
        let (head_h, title_h, row_h) = heights(self.fonts());
        self.pn
            .views
            .iter()
            .map(|(_, v)| {
                head_h + v.sections.iter().map(|s| title_h + s.rows.len() as i32 * row_h).max().unwrap_or(0) + 8
            })
            .sum()
    }

    pub(super) fn draw_pane_bus(&self, cv: &mut Canvas, r: Rect) {
        let f = self.fonts();
        let (head_h, title_h, row_h) = heights(f);
        let views = &self.pn.views;
        if views.is_empty() {
            cv.text(
                &f.sb,
                r.x + 12,
                r.y + r.h / 2 + 5,
                "No bus view: Decode > Protocol with a view of its own, decoder on",
                DIM,
            );
            return;
        }
        // room right of the text for the close button
        let w = r.w - 54;
        let mut y = r.y + 4;
        for (who, v) in views {
            cv.text(&f.s, r.x + 12, y + (head_h + f.s.size) / 2 + 1, who, DIM);
            if let Some((s, tone)) = &v.status {
                let col = match tone {
                    Tone::Good => GREEN,
                    Tone::Bad => RED,
                    Tone::Neutral => LABEL,
                };
                let x = r.x + 12 + f.s.width(who) + 14;
                let s = startup::fit_text(&f.sb, s, (r.x + w - x - 20).max(0));
                let pill = Rect::new(x, y + 4, f.sb.width(&s) + 20, head_h - 6);
                cv.round(pill, 6, mix(BG, col, 60), 255);
                cv.text(&f.sb, pill.x + 10, pill.y + (pill.h + f.sb.size) / 2 - 2, &s, col);
            }
            y += head_h;
            let n = v.sections.len().max(1) as i32;
            let col_w = (w - 12) / n;
            for (i, s) in v.sections.iter().enumerate() {
                let x = r.x + 12 + i as i32 * col_w;
                let room = col_w - 12;
                cv.text(&f.sb, x, y + title_h - 6, &startup::fit_text(&f.sb, &s.title, room), LABEL);
                for (j, row) in s.rows.iter().enumerate() {
                    let ry = y + title_h + j as i32 * row_h;
                    if ry + row_h > r.y + r.h {
                        break;
                    }
                    cv.text(&f.s, x, ry + row_h - 5, &startup::fit_text(&f.s, row, room), TEXT);
                }
            }
            y += v.sections.iter().map(|s| title_h + s.rows.len() as i32 * row_h).max().unwrap_or(0) + 8;
            if y >= r.y + r.h {
                break;
            }
            cv.hline(r.x + 8, r.x + w, y - 4, LINE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn byte_frame(seq: u64, byte: u8, stamp: u64) -> crate::board::Frame {
        let mut wave = oos_dsp::decode::gen::Wave::new(0.0, 3.3, 20e-9);
        wave.level(true, 5.5e-3);
        wave.uart(byte.into(), 8, oos_dsp::decode::Parity::None, 1, 19200.0);
        wave.level(true, 4e-3);
        let signal = wave.done();
        let dt = 1e-6;
        let samples = (0..10_000).map(|k| signal.v(f64::from(k) * dt) as f32).collect();
        crate::board::Frame {
            seq,
            stamp,
            dt,
            pre: 5000,
            ch: [samples, vec![], vec![], vec![]],
            // A window of a deeper capture: STOP can deliver a new window.
            acq: (1.0 / dt, 100_000),
            ..Default::default()
        }
    }

    fn assert_byte(ui: &Ui, byte: u8, total: usize) {
        let view = &ui.pn.views[0].1;
        assert_eq!(view.sections[0].rows, [format!("{byte:02X}")]);
        assert_eq!(view.status.as_ref().unwrap().0, format!("{total} bytes"));
    }

    fn hw_bus() -> (Ui, crate::board::HwShared) {
        let shared = crate::board::HwShared::default();
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        ui.set_dec_proto(Proto::from_key("Example").unwrap());
        ui.m.dec_on = true;
        ui.m.dec_src = 0;
        ui.m.tscale = tscales().iter().position(|&x| (x - 1e-3).abs() < 1e-9).unwrap();
        ui.m.pane = tables::PANE_BUS;
        ui.step(0.3);
        (ui, shared)
    }

    #[test]
    fn bus_view_counts_run_deliveries_before_drawing_credit() {
        let _workers = crate::drawpipe::keep_out();
        let (mut ui, shared) = hw_bus();
        assert!(ui.fast_ok());
        let credit = ui.counts.wfm_total;
        for (seq, byte) in [(1, b'A'), (2, b'B')] {
            // Deliver the newest record between pane ticks, then hold its drawing credit until both have arrived.
            crate::board::lock(&shared).queue.push_back(byte_frame(seq, byte, ui.m.hw_stamp));
            ui.step(0.01);
            assert_eq!(ui.counts.records, seq);
            ui.counts.wfm_total = credit;
            ui.step(0.3);
            assert_byte(&ui, byte, seq as usize);
        }
        ui.counts.wfm_total += 2;
        ui.step(0.3);
        assert_byte(&ui, b'B', 2);
    }

    #[test]
    fn bus_view_waits_for_completed_packets_on_the_held_record() {
        let _workers = crate::drawpipe::keep_out();
        let (mut ui, shared) = hw_bus();
        crate::board::lock(&shared).queue.push_back(byte_frame(1, b'A', ui.m.hw_stamp));
        ui.step(0.3);
        assert_byte(&ui, b'A', 1);

        for (seq, empty) in [(2, false), (3, true)] {
            let previous = ui.pn.view_slots[0].rec;
            let mut deep = byte_frame(seq, b'B', ui.m.hw_stamp);
            deep.ch[0].resize(262_145, 3.3);
            deep.acq.1 = deep.ch[0].len();
            if empty {
                deep.ch[0].fill(3.3);
            }
            crate::board::lock(&shared).queue.push_back(deep);
            ui.step(0.3);
            assert_byte(&ui, if empty { b'B' } else { b'A' }, seq as usize - 1);
            assert_eq!(ui.pn.view_slots[0].rec, previous);

            ui.decoder_wait_ready_for_test();
            for _ in 0..2 {
                ui.step(0.3);
                assert_eq!(ui.counts.records, seq);
                assert_eq!(ui.pn.view_slots[0].rec, Some((seq, None)));
                if empty {
                    let view = &ui.pn.views[0].1;
                    assert!(view.sections[0].rows.is_empty());
                    assert_eq!(view.status.as_ref().unwrap().0, "2 bytes");
                } else {
                    assert_byte(&ui, b'B', 2);
                }
            }
            assert_eq!(ui.decoder_worker_state_for_test().1 as u64, seq);
        }
    }

    #[test]
    fn bus_view_first_pending_keeps_the_decoder_entry() {
        let _workers = crate::drawpipe::keep_out();
        // raw records with the decoder off too: at 1 ms/div the played crop compresses, and switching the decoder on
        // would then start a new view and leave the record queued before it out (`policy::compress::gains`)
        crate::board::policy::compress::force(Some(false));
        let (mut ui, shared) = hw_bus();
        ui.m.dec_on = false;
        ui.step(0.3);
        ui.m.dec_on = true;
        let mut deep = byte_frame(1, b'A', ui.m.hw_stamp);
        deep.ch[0].resize(262_145, 3.3);
        deep.acq.1 = deep.ch[0].len();
        crate::board::lock(&shared).queue.push_back(deep);
        ui.step(0.3);
        assert_eq!(ui.pn.views[0].0, "D1 Example");
        assert_eq!(ui.pn.views[0].1.status.as_ref().unwrap().0, super::super::reference_decode::COMPUTING);
        assert!(ui.pn.view_slots[0].rec.is_none());
        assert!(ui.pn.view_slots[0].mem.is_none());
        ui.decoder_wait_ready_for_test();
        ui.step(0.3);
        assert_byte(&ui, b'A', 1);
    }

    #[test]
    fn bus_view_clear_during_decode_starts_the_module_memory_over() {
        let _workers = crate::drawpipe::keep_out();
        let (mut ui, shared) = hw_bus();
        crate::board::lock(&shared).queue.push_back(byte_frame(1, b'A', ui.m.hw_stamp));
        ui.step(0.3);
        let mut deep = byte_frame(2, b'B', ui.m.hw_stamp);
        deep.ch[0].resize(262_145, 3.3);
        deep.acq.1 = deep.ch[0].len();
        crate::board::lock(&shared).queue.push_back(deep);
        ui.step(0.3);
        assert_byte(&ui, b'A', 1);
        ui.clear_display();
        ui.decoder_wait_ready_for_test();
        ui.step(0.3);
        assert!(ui.last[0].is_none());
        let view = &ui.pn.views[0].1;
        assert!(view.sections[0].rows.is_empty());
        assert_eq!(view.status.as_ref().unwrap().0, "0 bytes");

        // A missing reference still feeds empty packets and consumes the new record.
        ui.m.dec_src = DEC_REF_BASE;
        crate::board::lock(&shared).queue.push_back(byte_frame(3, b'C', ui.m.hw_stamp));
        ui.step(0.3);
        assert_eq!(ui.decode_packets_of(&ui.m).unwrap_err(), "Reference source empty");
        let view = &ui.pn.views[0].1;
        assert!(view.sections[0].rows.is_empty());
        assert_eq!(view.status.as_ref().unwrap().0, "0 bytes");
        assert_eq!(ui.pn.view_slots[0].rec, Some((3, None)));
        ui.m.dec_src = 0;
        crate::board::lock(&shared).queue.push_back(byte_frame(4, b'D', ui.m.hw_stamp));
        ui.step(0.3);
        assert_byte(&ui, b'D', 1);
    }

    #[test]
    fn bus_view_stop_final_origin() {
        let _workers = crate::drawpipe::keep_out();
        for (seen, pending, known) in
            [(true, false, true), (false, false, true), (true, true, true), (true, false, false)]
        {
            let (mut ui, shared) = hw_bus();
            crate::board::lock(&shared).queue.push_back(byte_frame(1, b'A', ui.m.hw_stamp));
            ui.step(0.3);
            assert_byte(&ui, b'A', 1);
            if seen {
                let mut b = byte_frame(2, b'B', ui.m.hw_stamp);
                if pending {
                    b.ch[0].resize(262_145, 3.3);
                    b.acq.1 = b.ch[0].len();
                }
                crate::board::lock(&shared).queue.push_back(b);
                ui.step(0.3);
                assert_byte(&ui, if pending { b'A' } else { b'B' }, if pending { 1 } else { 2 });
            }
            assert!(ui.stop_wants_final());
            ui.m.run = RunState::Stop;
            // Request STOP without another pane tick that could feed the pending original.
            ui.step(0.01);
            if pending {
                ui.decoder_wait_ready_for_test();
            }
            {
                let mut hw = crate::board::lock(&shared);
                hw.queue.push_back(crate::board::Frame {
                    reread: true,
                    origin: known.then_some(2),
                    ..byte_frame(3, b'B', ui.m.hw_stamp)
                });
                hw.final_ack = hw.final_req;
            }
            ui.step(0.3);
            let raw = &ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame;
            assert_eq!((raw.seq, raw.reread), (3, true));
            let total = if seen && !pending && !known { 3 } else { 2 };
            assert_byte(&ui, b'B', total);
            ui.m.run = RunState::Run;
            ui.step(0.3);
            crate::board::lock(&shared).queue.push_back(byte_frame(4, b'C', ui.m.hw_stamp));
            ui.step(0.3);
            assert_byte(&ui, b'C', total + 1);
        }
    }

    #[test]
    fn bus_view_reuses_capture_across_stop_reads_and_run_restore() {
        let _workers = crate::drawpipe::keep_out();
        let (mut ui, shared) = hw_bus();
        crate::board::lock(&shared).queue.push_back(byte_frame(1, b'A', ui.m.hw_stamp));
        ui.step(0.3);
        assert_byte(&ui, b'A', 1);
        ui.m.run = RunState::Stop;
        crate::board::lock(&shared).final_ack = ui.stop.final_req;
        ui.step(0.3);
        let delay = ui.m.delay;
        for (seq, window) in [(2, delay + 1e-3), (3, delay)] {
            ui.m.delay = window;
            ui.step(0.3);
            assert!(crate::board::lock(&shared).keep_replay(byte_frame(seq, b'A', ui.m.hw_stamp)));
            ui.step(0.3);
            assert_eq!(ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.seq, seq);
            assert_byte(&ui, b'A', 1);
        }
        ui.m.run = RunState::Run;
        ui.step(0.3);
        assert_eq!(ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.seq, 1);
        assert_byte(&ui, b'A', 1);
        ui.history_step(0);
        ui.step(0.3);
        assert_byte(&ui, b'A', 2);
        ui.history_step(0);
        ui.step(0.3);
        assert_byte(&ui, b'A', 2);
        ui.bus_views_clear();
        ui.step(0.3);
        assert_byte(&ui, b'A', 1);
        ui.m.dec_on = false;
        ui.step(0.3);
        assert!(ui.pn.views.is_empty());
        ui.m.dec_on = true;
        ui.step(0.3);
        assert_byte(&ui, b'A', 1);
    }

    /// The example module's view comes up in the Bus view pane with its status and rows, and goes when the decoder
    /// switches to a protocol without one.
    #[test]
    fn bus_view_shows_the_module_view() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.set_dec_proto(Proto::from_key("Example").unwrap());
        ui.m.dec_on = true;
        ui.m.tscale = tscales().iter().position(|&x| (x - 1e-3).abs() < 1e-6).unwrap();
        ui.m.pane = tables::PANE_BUS;
        let mut views = Vec::new();
        for _ in 0..6 {
            ui.step(0.3);
            views = ui.pn.views.clone();
            if views.first().is_some_and(|(_, v)| v.sections.first().is_some_and(|s| !s.rows.is_empty())) {
                break;
            }
        }
        let (who, v) = views.first().expect("no view");
        assert_eq!(who, "D1 Example");
        assert_eq!(v.status.as_ref().map(|s| s.1), Some(Tone::Good), "{:?}", v);
        assert!(v.sections[0].rows.iter().any(|r| r == "4F"), "{:?}", v);
        assert!(ui.pane_want() > 60);
        ui.set_dec_proto(Proto::UART);
        ui.step(0.3);
        assert!(ui.pn.views.is_empty());
    }
}
