// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The statistics epoch of the drawers' per-frame measurement statistics (draw-pipeline plan, step 8b). The maps a
//! drawer draws belong to a view generation (`View::gen`); the statistics it folds with them (`framestats::fold_frame`,
//! a batch's newest record apart, `Acc::newest`) belong to the epoch of the screen's statistics the batch was fed in
//! (`Batch::epoch`: the screen counts it on at each clear of its statistics, `Ui::statistics_epoch`). The two start
//! over on different changes (ADR 0108, a row's `resets`):
//!
//! - a change of the picture alone (Dots, the pane, the zoom's size) makes a new view generation: the maps drawn before
//!   are left out, their statistics stay;
//! - a clear of the screen's statistics (Reset statistics, a change of the scale) starts a new epoch: the statistics of
//!   the batches fed before it are left out, whether the view changed or not (Reset statistics is not in `Key`).
//!
//! On the staging path a set carries the statistics of one epoch: where two sets are folded (`fold`: the shares of a
//! batch, or whole batches into the set for the screen), the newer epoch's statistics stay and the older ones are left
//! out (`Acc::add_stats`), also where the older set's maps are left out for their view. The merge and the stopped
//! commit hand the screen the statistics of its current epoch only, from a set of any view (`Acc::deliver`).

use super::{lock, Acc, Merged, Pipe};
use crate::framestats::add_folds;

impl Pipe {
    /// The screen's statistics epoch (`Ui::statistics_epoch`), before each merge and stopped commit: a batch fed from
    /// now on carries it, and a merge hands on the statistics of this epoch only. Cost: the view's lock.
    pub fn set_statistics(&self, epoch: u64) {
        lock(&self.view).stats = epoch;
    }
}

impl Acc {
    /// `o`'s statistics added when they are of the same epoch; of a newer one, they replace these; of an older one,
    /// they are left out. The statistics of `o`'s newest records are moved, not copied (`Acc::add`).
    pub(super) fn add_stats(&mut self, o: &mut Acc) {
        if o.epoch > self.epoch {
            self.epoch = o.epoch;
            self.folds.clone_from(&o.folds);
            self.newest.clear();
            std::mem::swap(&mut self.newest, &mut o.newest);
        } else if o.epoch == self.epoch {
            add_folds(&mut self.folds, &o.folds);
            if self.newest.len() < o.newest.len() {
                std::mem::swap(&mut self.newest, &mut o.newest);
            }
            self.newest.append(&mut o.newest);
        }
    }

    /// Its statistics into the screen's `got` when they are of the screen's current epoch `now`; else left out.
    pub(super) fn deliver(&mut self, now: u64, got: &mut Merged) {
        if self.epoch == now {
            add_folds(&mut got.folds, &self.folds);
            got.newest.append(&mut self.newest);
        }
    }
}
