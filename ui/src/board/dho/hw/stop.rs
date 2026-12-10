// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! STOP in the acquisition thread (docs/fork/stop-exact.md): the hold, with the newest frame read once more raw where
//! the live compression or the deep measurements want it, and the views read again from the stored record. The state
//! between passes is the last batch read and the view last read for. A change of what a STOP keeps or reads goes here.

use super::decode::decode_with;
use super::plan::{disarm, final_replay, stop_plan};
use super::slow::Io;
use super::{execute, port};
use crate::board::policy::capture::{self, Stop, Takeover};
use crate::board::{lock, Frame, Kept};
use oos_hal::dho::bus::{Bus, DmaBuf};
use oos_hal::dho::seq;

/// The start of the line a RUN or SINGLE after a STOP logs while it waits for the stopped run (`StopRun::gate`).
pub(super) const WAITS: &str = "RUN waits for the stopped run";

/// The view last read for, and whether arming is paused for a STOP (`Shared::hold`). The retained ring slot
/// belongs to `Armed`, so every disarm can invalidate it.
#[derive(Default)]
pub(super) struct StopRun {
    /// the view (time per div, delay) last read for, and the stamp it was read under
    replayed: Option<((f64, f64), u64)>,
    /// the stamp of the batch whose record the views are read again from (`Frame::captured`), written by the hold
    /// where the batch read last is that record; None where the thread does not know it
    captured: Option<u64>,
    pub(super) paused: bool,
    /// a RUN or SINGLE after this STOP had to wait (`gate`), and said so
    reported: bool,
    /// what the hardware confirmed of the STOP held (`confirm`), kept apart from the screen's STOP
    stop: Stop,
    /// the screen's takeover of a completed SINGLE's record (`takeover`)
    takeover: Takeover,
}

impl StopRun {
    /// RUN or SINGLE after a STOP (`paused`), in every mode: Ok when `teardown` proves the stopped run torn down (no
    /// read-out buffer of it still with a reader, `Workers::teardown`, ADR 0098). Else it waits; the first wait after
    /// a STOP or a start returns its line for the log.
    pub(super) fn gate(&mut self, teardown: Result<(), usize>) -> Result<(), Option<String>> {
        let n = match teardown {
            Ok(()) => {
                self.reported = false;
                return Ok(());
            }
            Err(n) => n,
        };
        let first = !std::mem::replace(&mut self.reported, true);
        let s = if n == 1 { "" } else { "s" };
        Err(first.then(|| format!("{}: {} read-out buffer{} still in use", WAITS, n, s)))
    }

    /// What the hardware confirmed of the STOP held (`Stop`; tests).
    #[cfg(test)]
    pub(super) fn stop_seen(&self) -> Stop {
        self.stop
    }

    /// A stop pulse of the STOP held: `pulse` when one went out (something was armed or unconfirmed), `unconfirmed`
    /// when its STOPPED poll ran out. STOPPED seen, on the first poll or a retry, makes the STOP observed; a pass with
    /// nothing to stop changes nothing once the STOP has its state. A reconfiguration that ends the retries leaves it
    /// unconfirmed: STOPPED was never seen. Each change is logged, an unconfirmed STOP on the status line too.
    pub(super) fn confirm(&mut self, pulse: bool, unconfirmed: bool, out: &crate::board::HwShared) {
        let next = match (self.stop, pulse, unconfirmed) {
            (_, _, true) => Stop::Unconfirmed,
            (_, true, false) => Stop::Observed,
            (Stop::Running, false, false) => Stop::Unarmed,
            (seen, ..) => seen,
        };
        if next == self.stop {
            return;
        }
        match (self.stop, next) {
            (Stop::Unconfirmed, _) => {
                super::report(out, "STOP observed after a retry: the FSM reported STOPPED".into())
            }
            (_, Stop::Observed) => eprintln!("oos-ui hw: STOP observed: the FSM reported STOPPED"),
            (_, Stop::Unarmed) => eprintln!("oos-ui hw: STOP with nothing armed: no stop pulse, STOPPED not polled"),
            _ => super::report(
                out,
                "STOP not confirmed: the FSM did not report STOPPED after the stop pulse; retrying".into(),
            ),
        }
        self.set_stop(next);
    }

    /// A disarm retry saw STOPPED (`Loop::recover_disarm`): an unconfirmed STOP is observed now; else nothing.
    pub(super) fn retried(&mut self, out: &crate::board::HwShared) {
        if self.stop == Stop::Unconfirmed {
            self.confirm(true, false, out);
        }
    }

    /// No STOP held: a RUN or SINGLE was taken, and a STOP's state is over.
    pub(super) fn running(&mut self) {
        if self.stop != Stop::Running {
            self.set_stop(Stop::Running);
        }
    }

    fn set_stop(&mut self, s: Stop) {
        self.stop = s;
        capture::note_stop(s);
    }

    /// The takeover of a completed SINGLE's record as the loop saw it (`Takeover`; tests).
    #[cfg(test)]
    pub(super) fn takeover(&self) -> Takeover {
        self.takeover
    }

    pub(super) fn set_takeover(&mut self, t: Takeover) {
        if self.takeover != t {
            self.takeover = t;
            capture::note_takeover(t);
        }
    }

    /// STOP (again) while arming is paused: a RUN or SINGLE after it reports its own wait.
    pub(super) fn held(&mut self) {
        self.reported = false;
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
        last_read: Option<&super::batch::Fresh>,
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
        let retained = last_read.filter(|(lb, _, count, ..)| {
            armed.retained.as_ref().is_some_and(|(saved, _, slot)| saved == lb && *count > 0 && *slot == count - 1)
        });
        // the stamp its frames went to the screen with: the views read again from it keep it (#1038), also across a
        // RUN that has read no batch yet (`last_read` None) while the record of the STOP before is still retained
        self.captured = match retained {
            Some((.., read_stamp, _)) => Some(*read_stamp),
            None => self.captured.filter(|_| last_read.is_none() && armed.retained.is_some()),
        };
        let replay =
            retained.filter(|(.., read_stamp, _)| *read_stamp == stamp).and_then(|(lb, lp, count, raw, _, origin)| {
                final_replay(lb, lp, *count, *raw, ahead, deep_want).map(|ds| (ds, *lp, *count, *origin))
            });
        let match_cores = lock(out).cores;
        let last = if let Some((ds, lp, count, origin)) = replay {
            seq::read_raw_again(state, &ds, &lp, bar, c2h, raw_dma, count - 1, |_| {})?;
            *n += 1;
            // the newest frame of a batch already read: no acquisition of its own (`Frame::reread`), its own number
            // for its data, and the one the batch gave the record where it is known (`Frame::origin`)
            let mut f = decode_with(raw_dma.data(), &ds, &lp, *n, match_cores.then_some(cores));
            (f.stamp, f.reread, f.origin) = (stamp, true, origin);
            Some(f)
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
    /// division, delay) the newest frame of the last batch is read again (`stop_plan`), once per view and stamp;
    /// settings changed meanwhile wait for RUN. The record read goes to the screen with the view and stamp it was read
    /// for (`Replay`), its samples with the stamp of their batch (`Frame::captured`), and only while the screen still
    /// holds both and the STOP: else it is dropped, its charge given back, and the view the screen holds then is read
    /// on a later pass.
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
            Some((lb, lp, idx)) if self.replayed != Some((v, stamp)) => {
                // charged before the read: refused at the bound, nothing is read or decoded, the record before it
                // stays and this view is not read yet: it is asked for again on a later pass, paced as an idle one
                let Some(charge) = Kept::reserve() else {
                    clock.sleep_us(20000);
                    return Ok(());
                };
                self.replayed = Some((v, stamp));
                let (rb, ti) = stop_plan(lb, lp, v.0, v.1);
                let steps = state.reread_steps(&rb, lp, *idx);
                let bytes = execute::<P>(&steps, bar, None, c2h, lines, clock)?;
                let fb = seq::frame_bytes(&rb, lp);
                *n += 1;
                let m = lock(out).cores.then_some(cores);
                // the stamp of the view asked for, and that of the record its samples are (`Frame::captured`)
                let (captured, fixed_ti) = (self.captured, Some(ti));
                let f =
                    Frame { stamp, captured, fixed_ti, ..decode_with(&bytes[..fb.min(bytes.len())], &rb, lp, *n, m) };
                // kept under the charge until the screen takes it; a failed read above gave the charge back. The view,
                // the stamp or the STOP may have moved during the read: then nothing is kept
                let mut g = lock(out);
                if g.hold && g.stop_view == Some(v) && g.stamp == stamp {
                    g.replay = Some(crate::board::Replay::new(v, stamp, charge.keep(f)));
                } else {
                    self.replayed = None;
                }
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
