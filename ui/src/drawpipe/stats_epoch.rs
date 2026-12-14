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
//! The pipe learns a new epoch at the clear itself (`Ui::reset_catalog_statistics`), and before each merge and stopped
//! commit. A change of the settings (the scale) clears the statistics at once, but the hardware's settings stamp and
//! the view move only at the next step's hold (`wave::Source::hw_hold`): a batch fed in between carries the new epoch
//! and was recorded under the old settings. So a set's statistics also carry the settings stamp of the view they were
//! folded under (`Acc::stamp`), and only those of the screen's current stamp count: a change of the picture alone keeps
//! the stamp, a change of the settings moves it.
//!
//! On the staging path a set carries the statistics of one epoch and stamp: where two sets are folded (`fold`: the
//! shares of a batch, or whole batches into the set for the screen), the newer ones stay and the older ones are left
//! out (`Acc::add_stats`), also where the older set's maps are left out for their view. The merge and the stopped
//! commit hand the screen the statistics of its current epoch and stamp only, from a set of any view (`Acc::deliver`).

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
    /// `o`'s statistics added when they are of the same epoch and settings stamp; of a newer one, they replace these;
    /// of an older one, they are left out. The statistics of `o`'s newest records are moved, not copied (`Acc::add`).
    pub(super) fn add_stats(&mut self, o: &mut Acc) {
        if o.epoch < self.epoch || o.stamp < self.stamp {
            return;
        }
        if (o.epoch, o.stamp) != (self.epoch, self.stamp) {
            (self.epoch, self.stamp) = (o.epoch, o.stamp);
            self.folds.clone_from(&o.folds);
            self.newest.clear();
            std::mem::swap(&mut self.newest, &mut o.newest);
        } else {
            add_folds(&mut self.folds, &o.folds);
            if self.newest.len() < o.newest.len() {
                std::mem::swap(&mut self.newest, &mut o.newest);
            }
            self.newest.append(&mut o.newest);
        }
    }

    /// Its statistics into the screen's `got` when they are of the screen's current epoch and settings stamp `now`
    /// (frames of older settings measured under their view are left out with their maps); else left out.
    pub(super) fn deliver(&mut self, now: (u64, u64), got: &mut Merged) {
        if self.epoch == now.0 && self.stamp >= now.1 {
            add_folds(&mut got.folds, &self.folds);
            got.newest.append(&mut self.newest);
        }
    }
}
