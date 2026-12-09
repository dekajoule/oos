// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Whole batches meant for a later step than the next merge's (#998, the locked cadence): their maps are held and
//! folded into the set for the screen by the merge of their step, so a step shows the batches aimed at it and no
//! others. Aimed with a lead larger than their drawing (the workers' estimate of what is before them), the batches of
//! a step at two a step were whole a step early and merged with the step before: the DHO924S showed Dots On pictures
//! of 1 to 102 records (2026-12-09, a step whose batches went early stood in with one record).
//!
//! Where a step is meant for K batches (`Ask::per_step`, the owner's choice of 2026-12-09), their sets are held until
//! all K are whole and go to the set for the screen together: a step shows K batches or keeps its picture, never one
//! of them alone (shown as they came, Dots On at the reference view showed pictures of 17 or 34 records on the
//! DHO924S, 2026-12-09). One batch a step is held as before.

use super::{fold, Acc, Mail, Pipe};
use crate::board::pipe::Counters;
use std::sync::Mutex;

/// Sets held for later steps at most, a step's batches each: two steps of two sets. Beyond, the oldest step held goes
/// to the set for the screen at once (with one batch a step: the batch itself).
const HELD: usize = 4;

/// Steps after its own that a step whose batches are not all whole is folded anyway (`Pipe::release_later`): the
/// others were cancelled after their aim, or none of their records reached a picture, and do not come.
const LOST_AFTER: u64 = 2;

/// What a whole batch is meant for (`record::Record::later`): its target step, the batches meant for it (K), and
/// whether the target comes after the next merge's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aim {
    pub target: u64,
    pub per_step: u32,
    pub early: bool,
}

/// The sets held for one step: the batches meant for it whole so far, and their sets.
pub(super) struct Held {
    target: u64,
    per_step: u32,
    whole: u32,
    sets: Vec<Acc>,
}

impl Held {
    fn due(&self, step: Option<u64>) -> bool {
        step.is_none_or(|s| self.target <= s && (self.whole >= self.per_step || self.target + LOST_AFTER <= s))
    }
}

/// The sets of a whole batch (its maps and its picture in bands, either may be missing; `Batch`'s `Drop`) to `mail`:
/// with `aim` held for its step, or folded into what the UI has not taken yet (`fold`). One batch a step: a set
/// meant for a step after the next merge's is held, any other folded, as before. K a step: the sets of each are held
/// until the K-th is whole, then all go together, at once when their step is the next merge's, else at its merge.
/// Returns maps to draw the next ones into.
pub(super) fn publish(mail: &Mutex<Mail>, sets: Vec<Acc>, counters: &Counters, aim: Option<Aim>) -> Vec<Acc> {
    let mut go = Vec::new();
    let mut spares = Vec::new();
    match aim {
        Some(a) if a.per_step <= 1 => {
            for set in sets {
                let mut mb = Mail::lock(mail);
                if a.early && mb.held_sets() < HELD {
                    mb.later.push(Held { target: a.target, per_step: 1, whole: 1, sets: vec![set] });
                    spares.extend(mb.spare.pop());
                } else {
                    drop(mb);
                    go.push(set);
                }
            }
        }
        Some(a) => {
            let mut mb = Mail::lock(mail);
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
            if h.whole >= h.per_step && !a.early {
                go.extend(mb.later.remove(i).sets);
            } else if mb.held_sets() > HELD * a.per_step as usize {
                let oldest = (0..mb.later.len()).min_by_key(|&j| mb.later[j].target).unwrap_or(0);
                go.extend(mb.later.remove(oldest).sets);
            }
        }
        None => go = sets,
    }
    spares.extend(go.into_iter().filter_map(|a| fold(mail, None, a, counters)));
    spares
}

impl Mail {
    /// The sets held for later steps.
    fn held_sets(&self) -> usize {
        self.later.iter().map(|h| h.sets.len()).sum()
    }
}

impl Pipe {
    /// The sets held for steps up to `step` (None: all of them, unlocked or at the STOP) folded into the set for the
    /// screen, before the merge takes it: of a step meant for K batches only once all K are whole, or `LOST_AFTER`
    /// steps after it.
    pub(super) fn release_later(&self, step: Option<u64>) {
        let due: Vec<Acc> = {
            let mut mb = Mail::lock(&self.mail);
            let held = std::mem::take(&mut mb.later);
            let (due, keep): (Vec<Held>, Vec<Held>) = held.into_iter().partition(|h| h.due(step));
            mb.later = keep;
            due.into_iter().flat_map(|h| h.sets).collect()
        };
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
