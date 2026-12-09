// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Whole batches meant for a later step than the next merge's (#998, the locked cadence): their maps are held and
//! folded into the set for the screen by the merge of their step, so a step shows the batches aimed at it and no
//! others. Aimed with a lead larger than their drawing (the workers' estimate of what is before them), the batches of
//! a step at two a step were whole a step early and merged with the step before: the DHO924S showed Dots On pictures
//! of 1 to 102 records (2026-12-09, a step whose batches went early stood in with one record).

use super::{fold, Acc, Mail, Pipe};
use crate::board::pipe::Counters;
use std::sync::Mutex;

/// Sets held for later steps at most: two steps of two batches. A batch beyond goes to the set for the screen at once.
const HELD: usize = 4;

/// The maps of a whole batch to `mail` (`Batch`'s `Drop`): held where it is meant for the later step `later`
/// (`record::Record::later`), else folded into what the UI has not taken yet (`fold`); returns maps to draw the next
/// ones into.
pub(super) fn publish(mail: &Mutex<Mail>, a: Acc, counters: &Counters, later: Option<u64>) -> Option<Acc> {
    if let Some(step) = later {
        let mut mb = Mail::lock(mail);
        if mb.later.len() < HELD {
            mb.later.push((step, a));
            return mb.spare.pop();
        }
    }
    fold(mail, None, a, counters)
}

impl Pipe {
    /// The sets held for steps up to `step` (None: all of them, unlocked or at the STOP) folded into the set for the
    /// screen, before the merge takes it.
    pub(super) fn release_later(&self, step: Option<u64>) {
        let due: Vec<Acc> = {
            let mut mb = Mail::lock(&self.mail);
            let held = std::mem::take(&mut mb.later);
            let (due, keep) = held.into_iter().partition(|(s, _)| step.is_none_or(|step| *s <= step));
            mb.later = keep;
            due.into_iter().map(|(_, a)| a).collect()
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
