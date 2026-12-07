// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The finite jobs a remote command can wait for with `*OPC?`, `*OPC` and `*WAI`: an autoset, a SIM generation, a
//! SINGLE capture and a STOP until its record is in place (#24). Each gets a token when it starts; a fence taken at the command stays pending until those jobs end,
//! and counts as cancelled when the workflow starts over. A new kind of job that a command waits for gets its token
//! here. A query that reads a result the background computes for the record it asks about waits for it the same way,
//! at most `QUERY_WAIT` (`QueryFence`); a new kind of such result gets its arm of `Awaited`.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OperationState {
    Pending,
    Complete,
    Cancelled,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OperationToken {
    Auto(u64),
    Sim(u64, u64),
    Single(u64),
    Stop(u64),
}
/// The numbers of the jobs and the receipts of the finished ones (ADR 0062).
#[derive(Default)]
pub(super) struct Ledger {
    /// the last number given to a job (an autoset or a SINGLE)
    pub serial: u64,
    /// the number of the SINGLE capture armed last
    pub single: u64,
    /// the receipts of the finished jobs, the latest 128
    pub completed: std::collections::VecDeque<OperationToken>,
    /// what the remote query being run found still to come for its record (`Ui::query_scope`)
    awaited: std::cell::RefCell<Option<Awaited>>,
}

impl Ledger {
    /// The next job's number.
    pub fn next(&mut self) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        self.serial
    }

    /// A SINGLE capture is armed: it gets the next number.
    pub fn arm_single(&mut self) {
        self.single = self.next();
    }
}

/// Exact finite jobs at the barrier. Later captures never complete a cancelled job.
#[derive(Clone, Debug)]
pub(crate) struct Operations {
    epoch: u64,
    auto: Option<u64>,
    sim: Option<(u64, u64)>,
    single: Option<(u64, bool)>,
    stop: Option<u64>,
}
impl Operations {
    pub(crate) fn state(&self, ui: &Ui) -> OperationState {
        use OperationState::*;
        if self.epoch != ui.workflow_epoch {
            return Cancelled;
        }
        let now = ui.scpi_operations();
        let mut pending = false;
        for (token, active) in [
            (self.auto.map(OperationToken::Auto), self.auto.is_some() && self.auto == now.auto),
            (self.sim.map(|(epoch, id)| OperationToken::Sim(epoch, id)), self.sim.is_some() && self.sim == now.sim),
            (
                self.single.map(|(arm, _)| OperationToken::Single(arm)),
                self.single.is_some() && self.single == now.single,
            ),
            (self.stop.map(OperationToken::Stop), self.stop.is_some() && self.stop == now.stop),
        ] {
            if let Some(token) = token {
                if !ui.ops.completed.contains(&token) {
                    if active {
                        pending = true;
                    } else {
                        return Cancelled;
                    }
                }
            }
        }
        if pending {
            Pending
        } else {
            Complete
        }
    }
}
/// The longest a remote query waits for a result the background computes for the record it asks about.
pub(crate) const QUERY_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// A result the background computes for the record a query asks about, by its key: never samples, never reply room.
#[derive(Clone, Debug)]
pub(in crate::ui) enum Awaited {
    /// the Bandwidth fold of a record longer than the frame loop measures (bwtest_fold.rs)
    Bandwidth(super::bwtest::Key),
}

/// What a remote query's program waits for (`scpi::Program`, parked as for `*OPC?`): the result of its record, at most
/// until `until`. The frame loop never waits for it: each pass of the transport asks `waiting`, and the query runs again
/// once the result is there, or answers 9.9E37 when its time is up. When the record or the settings change meanwhile
/// the query runs again on the new ones and waits for their result in the time left: it never answers a value of
/// other settings.
#[derive(Clone, Debug)]
pub(crate) struct QueryFence {
    on: Awaited,
    until: std::time::Instant,
}

impl QueryFence {
    /// The query still waits: its result is still to come, and its time is not up.
    pub(crate) fn waiting(&self, ui: &Ui) -> bool {
        !self.expired()
            && match &self.on {
                Awaited::Bandwidth(key) => ui.bw_pending(key),
            }
    }

    pub(crate) fn expired(&self) -> bool {
        std::time::Instant::now() >= self.until
    }

    pub(crate) fn until(&self) -> std::time::Instant {
        self.until
    }

    /// The fence as one whose time is up.
    #[cfg(test)]
    pub(crate) fn expire(&mut self) {
        self.until = std::time::Instant::now();
    }
}

impl Ui {
    /// Runs a remote query that may read a result still to come for its record: what it reads says so
    /// (`query_awaits`), the result is asked of its worker here, and the fence the query can wait on comes back with
    /// the answer. `until`: the deadline of the fence it waited on before, which a new one keeps.
    pub(crate) fn query_scope<T>(
        &mut self,
        until: Option<std::time::Instant>,
        run: impl FnOnce(&mut Self) -> T,
    ) -> (T, Option<QueryFence>) {
        self.ops.awaited.replace(None);
        let answer = run(self);
        let fence = self.ops.awaited.take().map(|on| {
            match &on {
                Awaited::Bandwidth(key) => self.bw_ask(key.clone()),
            }
            QueryFence { on, until: until.unwrap_or_else(|| std::time::Instant::now() + QUERY_WAIT) }
        });
        (answer, fence)
    }

    /// In a remote query: a value it reads is a result still to come for its record.
    pub(in crate::ui) fn query_awaits(&self, on: Awaited) {
        self.ops.awaited.replace(Some(on));
    }

    pub(super) fn scpi_finish_operation(&mut self, token: OperationToken) {
        // Receipts are metadata only, bounded independently of waveform history.
        // An expired fence is interrupted rather than falsely completed.
        let done = &mut self.ops.completed;
        if done.back() != Some(&token) {
            if done.len() == 128 {
                done.pop_front();
            }
            done.push_back(token);
        }
    }
    pub(crate) fn scpi_arm_operation(&mut self) {
        self.ops.arm_single();
    }
    pub(crate) fn scpi_operations(&self) -> Operations {
        Operations {
            epoch: self.workflow_epoch,
            auto: self.auto_operation(),
            sim: self.sim_operation(),
            single: (self.m.trig_mode == TrigMode::Single && self.m.run == RunState::Run)
                .then(|| (self.ops.single, self.record_mode())),
            // a STOP of the hardware not yet taken by the step, or waiting for its last record (`Stop::final_until`)
            stop: (self.src.is_hw()
                && self.m.run == RunState::Stop
                && (self.seen.running || self.stop.final_until.is_some()))
            .then_some(self.stop.final_req),
        }
    }
}

#[cfg(test)]
impl Ui {
    /// The receipts at their bound, as after many finished operations: from here on the list takes no more room (the
    /// soak test compares the memory in use from one cycle to the next, `soak.rs`).
    pub(crate) fn scpi_receipts_fill(&mut self) {
        for n in 0.. {
            let before = self.ops.completed.len();
            self.scpi_finish_operation(OperationToken::Single(u64::MAX - n));
            if self.ops.completed.len() == before {
                break;
            }
        }
    }
}
