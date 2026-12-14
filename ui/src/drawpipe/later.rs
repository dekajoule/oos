// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Whole batches meant for a step whose merge has not come yet (#998, the locked cadence): their maps are held and
//! folded into the set for the screen by the merge of their step, so a step shows the batches aimed at it and no
//! others. Aimed with a lead larger than their drawing (the workers' estimate of what is before them), the batches of a
//! step at two a step were whole a step early and merged with the step before: the DHO924S showed Dots On pictures of 1
//! to 102 records (2026-12-09, a step whose batches went early stood in with one record).
//!
//! Where a step is meant for K batches (`Ask::per_step`, the owner's choice of 2026-12-09), their sets are held until
//! all K are whole and go to the set for the screen together: a step shows K batches or keeps its picture, never one of
//! them alone, and a step whose others never come is left out, counted (`lose`) (shown as they came, Dots On at the
//! reference view showed pictures of 17 or 34 records on the DHO924S, 2026-12-09). One batch a step is held as before.

use super::{fold, Acc, Mail, Pipe};
use crate::board::pipe::{Cause, Counters};
use std::sync::Mutex;

/// Sets held for later steps at most, for each batch a step (K): three steps of a batch's maps and its bands' set.
/// Beyond, with one batch a step the batch goes to the set for the screen at once (all its sets, or none held); with K
/// the oldest step held goes, whole, to the set for the screen, or, not whole, is left out (`lose`). Three: the board
/// reads a locked batch a step before its picture's step (the DHO board's `HELD_STEPS`), so a batch is whole a step and
/// more ahead and is held from then, the next step's batch and at times the one after it too.
pub(super) const HELD: usize = 6;

/// Steps after its own that a step whose batches are not all whole is left out (`Pipe::release_later`, `lose`): the
/// others were cancelled after their aim, aimed at a later step (`Ledger::step_for`), or none of their records reached
/// a picture. Shown, its batches would be one step's part in a newer step's picture.
const LOST_AFTER: u64 = 2;

/// What a whole batch is meant for (`record::Record::later`): its target step and the batches meant for it (K).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aim {
    pub target: u64,
    pub per_step: u32,
}

/// The sets held for one step: the batches meant for it whole so far, and their sets.
pub(super) struct Held {
    target: u64,
    per_step: u32,
    whole: u32,
    sets: Vec<Acc>,
}

impl Held {
    fn whole(&self) -> bool {
        self.whole >= self.per_step
    }
}

/// The sets of a whole batch (its maps and its picture in bands, either may be missing; `Batch`'s `Drop`) to `mail`:
/// with `aim` held for its step, or folded into what the UI has not taken yet (`fold`). One batch a step: a batch
/// meant for a step whose merge has not released yet (`Mail::released`) is held, any other folded. K a step: the sets
/// of each are held until the K-th is whole, then all go together, at once when their step's merge has released,
/// else at its merge. Decided under the mail's lock against the last step released, not the step clock: the step
/// begins before its merge, so a batch for the next step whole in between (the board reads a batch a step ahead, the
/// merge may wait for a due one) went to the screen at once and into this step's picture with this step's batch, two
/// steps' records in one picture (Dots Auto on the DHO924S, 1.5 % of its pictures, 2026-12-09); and a step clock read
/// before the lock may be a step old by then. Returns maps to draw the next ones into.
pub(super) fn publish(mail: &Mutex<Mail>, sets: Vec<Acc>, counters: &Counters, aim: Option<Aim>) -> Vec<Acc> {
    let (mut go, mut lost) = (Vec::new(), Vec::new());
    match aim {
        Some(a) if a.per_step <= 1 => {
            let mut mb = Mail::lock(mail);
            if a.target > mb.released && mb.held_sets() + sets.len() <= HELD {
                mb.later.push(Held { target: a.target, per_step: 1, whole: 1, sets });
            } else {
                go = sets;
            }
        }
        Some(a) => {
            let mut mb = Mail::lock(mail);
            let early = a.target > mb.released;
            let i = match mb.later.iter().position(|h| h.target == a.target) {
                Some(i) => i,
                None => {
                    mb.later.push(Held { target: a.target, per_step: a.per_step, whole: 0, sets: Vec::new() });
                    mb.later.len() - 1
                }
            };
            let h = &mut mb.later[i];
            (h.whole, h.per_step) = (h.whole + 1, h.per_step.max(a.per_step));
            h.sets.extend(sets);
            if h.whole() && !early {
                go.extend(mb.later.remove(i).sets);
            } else if mb.held_sets() > HELD * a.per_step as usize {
                let oldest = (0..mb.later.len()).min_by_key(|&j| mb.later[j].target).unwrap_or(0);
                let h = mb.later.remove(oldest);
                (if h.whole() { &mut go } else { &mut lost }).extend(h.sets);
            }
        }
        None => go = sets,
    }
    lose(mail, lost, counters);
    go.into_iter().filter_map(|a| fold(mail, None, a, counters)).collect()
}

/// The sets of a step whose batches did not all come, left out: their records not taken by the screen, counted
/// (`Cause::NotTaken`) and logged at the 1st, 2nd, 4th, ... step left out.
fn lose(mail: &Mutex<Mail>, sets: Vec<Acc>, counters: &Counters) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    if sets.is_empty() {
        return;
    }
    let frames: u64 = sets.iter().map(|a| a.frames).sum();
    counters.exclude_from(&counters.drawing, Cause::NotTaken, frames);
    let mut mb = Mail::lock(mail);
    sets.into_iter().for_each(|a| mb.keep(a));
    let n = N.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        eprintln!("oos-ui: a step without all its batches left out ({} records, {} so far; #998)", frames, n);
    }
}

impl Mail {
    /// The sets held for later steps.
    pub(super) fn held_sets(&self) -> usize {
        self.later.iter().map(|h| h.sets.len()).sum()
    }

    /// The sets held for later steps taken out, whole steps or not (`Pipe::discard`).
    pub(super) fn take_later(&mut self) -> Vec<Acc> {
        std::mem::take(&mut self.later).into_iter().flat_map(|h| h.sets).collect()
    }
}

impl Pipe {
    /// The sets held for steps up to `step` (None: all of them, unlocked or at the STOP) folded into the set for the
    /// screen, before the merge takes it: of a step meant for K batches only once all K are whole; one still short of
    /// them `LOST_AFTER` steps after it is left out (`lose`), never shown in a newer step's picture.
    pub(super) fn release_later(&self, step: Option<u64>) {
        let (mut due, mut lost) = (Vec::new(), Vec::new());
        {
            let mut mb = Mail::lock(&self.mail);
            mb.released = step.unwrap_or(mb.released);
            for h in std::mem::take(&mut mb.later) {
                match step {
                    None => due.extend(h.sets),
                    Some(s) if h.target <= s && h.whole() => due.extend(h.sets),
                    Some(s) if h.target + LOST_AFTER <= s => lost.extend(h.sets),
                    Some(_) => mb.later.push(h),
                }
            }
        }
        lose(&self.mail, lost, self.counters);
        for a in due {
            if let Some(s) = fold(&self.mail, None, a, self.counters) {
                Mail::lock(&self.mail).keep(s);
            }
        }
    }

    /// The last batch admitted was aimed at a step (the locked cadence): a step whose batch is late keeps its picture
    /// (`Ui::step_commit`). Not the batches in flight: a late one, or one fed without a target (the step clock being
    /// written at its admission), let the newest record stand in alone on the DHO924S (2026-12-09).
    pub fn locked(&self) -> bool {
        self.locked.load(std::sync::atomic::Ordering::Relaxed)
    }
}
