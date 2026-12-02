// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! STOP in the acquisition thread (docs/fork/stop-exact.md): the hold, with the newest frame read once more raw where
//! the live compression or the deep measurements want it, and the views read again from the stored record. The state
//! between passes is the last batch read and the view last read for. A change of what a STOP keeps or reads goes here.

use super::decode::decode_with;
use super::plan::{disarm, final_replay, stop_plan};
use super::slow::Io;
use super::{execute, port};
use crate::board::{lock, Frame};
use oos_hal::dho::bus::{Bus, DmaBuf};
use oos_hal::dho::hz;
use oos_hal::dho::seq::{self, Settings};

/// The view last read for, and whether arming is paused for a STOP (`Shared::hold`). The retained ring slot
/// belongs to `Armed`, so every disarm can invalidate it.
#[derive(Default)]
pub(super) struct StopRun {
    replayed: Option<(f64, f64)>,
    pub(super) paused: bool,
    /// the START after this STOP was refused (`start`): reported once
    refused: bool,
}

impl StopRun {
    /// RUN or SINGLE after a STOP (`paused`): it goes ahead when `teardown` proves the stopped run torn down (no
    /// read-out buffer of it still with a reader, `Workers::teardown`, ADR 0098), and the pause ends. Else it is refused
    /// for this pass and counted in `Counters::start_refused`; the first refusal of this STOP returns its status line.
    pub(super) fn start(
        &mut self,
        teardown: Result<(), String>,
        counters: &crate::board::pipe::Counters,
    ) -> Result<(), Option<String>> {
        match teardown {
            Ok(()) => {
                (self.paused, self.refused) = (false, false);
                Ok(())
            }
            Err(held) => {
                crate::board::pipe::Counters::add(&counters.start_refused, 1);
                let first = !std::mem::replace(&mut self.refused, true);
                Err(first.then(|| format!("START waits for the readers: {}", held)))
            }
        }
    }

    /// STOP: the batch in progress has been read. Once, before anything else of the STOP: disarm (a batch armed ahead
    /// writes the ring the views read again, so the last batch is gone with it), and the newest frame once more raw
    /// where the live compression or the deep measurements want it (the record that stays on screen). Both STOP ways go
    /// through here: the hold (PR #7) and the views read again (`view`). `last_read`: the batch read by the previous
    /// pass; `req`: the UI's final-frame request and what the deep measurements want, as read at the top of the pass.
    pub(super) fn hold<B: Bus, R: std::io::Read, C: oos_hal::dho::boot::Clock>(
        &mut self,
        io: Io<'_, B, R, C>,
        armed: &mut super::plan::Armed,
        last_read: Option<&(Settings, hz::Params, u32, bool, u64)>,
        raw_dma: &mut DmaBuf,
        cores: &mut crate::board::dho::cores::Cores,
        req: (u64, crate::board::DeepWant),
    ) -> Result<(), seq::Error> {
        let Io { state, bar, c2h, clock, out, n, stamp } = io;
        let (final_req, deep_want) = req;
        let ahead = armed.is_some();
        disarm(armed, state, bar, c2h, clock);
        if armed.unconfirmed {
            return Ok(());
        }
        let replay = last_read
            .filter(|(lb, _, count, _, read_stamp)| {
                *read_stamp == stamp
                    && armed
                        .retained
                        .as_ref()
                        .is_some_and(|(saved, _, slot)| saved == lb && *count > 0 && *slot == count - 1)
            })
            .and_then(|(lb, lp, count, raw, _)| {
                final_replay(lb, lp, *count, *raw, ahead, deep_want).map(|ds| (ds, *lp, *count))
            });
        let match_cores = lock(out).cores;
        let last = if let Some((ds, lp, count)) = replay {
            seq::read_raw_again(state, &ds, &lp, bar, c2h, raw_dma, count - 1, |_| {})?;
            *n += 1;
            // the newest frame of a batch already read: no acquisition of its own (`Frame::reread`)
            let f = decode_with(raw_dma.data(), &ds, &lp, *n, match_cores.then_some(cores));
            Some(Frame { stamp, reread: true, ..f })
        } else {
            None
        };
        let mut g = lock(out);
        if let Some(f) = last.filter(|f| f.stamp == g.stamp) {
            g.frame = f.clone();
            g.queue.push_back(f);
        }
        g.final_ack = final_req;
        drop(g);
        self.paused = true;
        Ok(())
    }

    /// STOP (normal acquisitions only): nothing is armed, the record in the ring stays; for the view `v` (time per
    /// division, delay) the newest frame of the last batch is read again (`stop_plan`), once per view; settings changed
    /// meanwhile wait for RUN.
    pub(super) fn view<P: port::Port>(
        &mut self,
        v: (f64, f64),
        io: Io<'_, P::Bus, P::Stream, P::Clock>,
        armed: &super::plan::Armed,
        lines: &mut P::Lines,
        cores: &mut crate::board::dho::cores::Cores,
    ) -> Result<(), seq::Error> {
        use oos_hal::dho::boot::Clock;
        let Io { state, bar, c2h, clock, out, n, stamp } = io;
        // a final-frame request of the UI while the views are read again: answered as the hold does
        {
            let mut g = lock(out);
            g.final_ack = g.final_req;
        }
        match &armed.retained {
            Some((lb, lp, idx)) if self.replayed != Some(v) => {
                self.replayed = Some(v);
                let (rb, ti) = stop_plan(lb, lp, v.0, v.1);
                let steps = state.reread_steps(&rb, lp, *idx);
                let bytes = execute::<P>(&steps, bar, None, c2h, lines, clock)?;
                let fb = seq::frame_bytes(&rb, lp);
                *n += 1;
                let m = lock(out).cores.then_some(cores);
                let f =
                    Frame { stamp, fixed_ti: Some(ti), ..decode_with(&bytes[..fb.min(bytes.len())], &rb, lp, *n, m) };
                lock(out).replay = Some(f);
            }
            _ => clock.sleep_us(20000),
        }
        Ok(())
    }

    /// No view to read for (running, or roll and scan): the next view asked for is read again.
    pub(super) fn no_view(&mut self) {
        self.replayed = None;
    }
}
