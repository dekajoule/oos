// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The records a picture holds at least under minimum persistence (draw-pipeline plan, the flicker gate). Such a
//! picture shows the whole batches merged in its step alone (`Pipe::merge` swaps their maps in), so it holds as many
//! records as those batches: a short batch (a fill cut at the step's source time, a grant less the backlog) or a
//! single record standing in for its batch (`Ui::step_commit`) made a picture with a fraction of the records of the
//! others. With Dots On every record lights only the pixels its samples hit, so such a picture is thin across the whole
//! width (DHO804, 5 us/div, 2026-12-08: down to about half the trace pixels); brightness is graded per record
//! (`picture_ref`) and does not hide it.
//!
//! The floor follows the records the steps bring (`came`, smoothed by an eighth a step, held records counted once,
//! when they came): a picture holds `SHARE` of them at least. A merge that finds fewer keeps the last picture and the
//! set, which the next batches fold into (`Pipe::merge`); its wait for a batch due in the step goes on while the set
//! is short (`Pipe::await_due`). The step's deadline forces the picture out: a set is held `HOLD` steps in a row at
//! most, then shown whatever it holds. Where the steps bring about one record (slow time bases) the floor is at most
//! one and nothing is held. A new view (`Pipe::set_view`: a time base, depth or scale changed) learns the floor anew
//! from nothing: the records a step brings may differ by orders of magnitude, and the old floor held every other step
//! for about a second while it fell. Cost: a few integer operations a step under the mailbox's lock.

/// The share of the records a step brings on average that a picture holds at least: nine tenths (the gate of the
/// parity release: no picture below 90 % of the median).
pub const SHARE: (u64, u64) = (9, 10);

/// Steps in a row a merge holds a set below the floor: one. The step after shows it with what came meanwhile, so no
/// batch waits longer than a step for the floor, and a stream whose records per step fall for good (a slower trigger)
/// moves the floor down within a few steps.
pub const HOLD: u32 = 1;

/// Fraction bits of the smoothed records a step.
const Q: u32 = 4;

#[derive(Default)]
pub struct Floor {
    /// records a step brings, smoothed by an eighth a step, in units of 2^-`Q`
    per_step: u64,
    /// records of the set for the screen already counted (it stayed in the mailbox), until a merge takes it
    carried: u64,
    /// steps in a row the set was held below the floor
    held: u32,
    /// the view the floor was learnt under (`View::gen`)
    view: Option<u64>,
}

impl Floor {
    /// The records a picture holds at least.
    pub fn records(&self) -> u64 {
        (self.per_step * SHARE.0 / SHARE.1) >> Q
    }

    /// A step's merge under the view `view` finds a set of `frames` records for the screen drawn under the view `of`
    /// (None, 0: none, or a drawer folding it): what came since the last step joins the average. Under a new view the
    /// floor starts from nothing; a set of another view counts none.
    pub fn came(&mut self, frames: u64, of: Option<u64>, view: Option<u64>) {
        if view != self.view {
            (self.per_step, self.carried, self.view) = (0, 0, view);
        }
        let frames = if of == view { frames } else { 0 };
        let new = frames.saturating_sub(self.carried) << Q;
        self.per_step = self.per_step - self.per_step / 8 + new / 8;
        self.carried = self.carried.max(frames);
    }

    /// Whether a step's merge under the view `view` holds the set of `frames` records drawn under the view `of`: the
    /// picture would be replaced (`clear`: minimum persistence) by a set of this view with fewer records than the
    /// floor, not held `HOLD` steps yet (`holds`).
    pub fn holds_set(&mut self, frames: u64, of: Option<u64>, view: Option<u64>, clear: bool) -> bool {
        clear && frames > 0 && of.is_some() && of == view && self.holds(frames)
    }

    /// Whether a set of `frames` records is held: it is short of the floor and has not been held `HOLD` steps yet.
    /// Counts the hold.
    pub fn holds(&mut self, frames: u64) -> bool {
        let hold = frames < self.records() && self.held < HOLD;
        self.held += hold as u32;
        hold
    }

    /// Whether a set of `frames` records (None: no set) holds the floor's records: a merge's wait for a due batch ends
    /// with it (`Pipe::await_due`).
    pub fn enough(&self, frames: Option<u64>) -> bool {
        frames.is_some_and(|n| n >= self.records())
    }

    /// The set is taken (merged, committed at the STOP) or left out: nothing carried.
    pub fn taken(&mut self) {
        (self.carried, self.held) = (0, 0);
    }
}

impl super::Mail {
    /// The set for the screen taken (merged, committed at the STOP, left out), the floor's count of it with it. None
    /// while a drawer folds into it: its records stay counted.
    pub(super) fn take_full(&mut self) -> Option<super::Acc> {
        let a = self.full.take();
        if a.is_some() {
            self.floor.taken();
        }
        a
    }
}

impl super::Pipe {
    /// The records a picture under minimum persistence holds at least (`floor`).
    pub fn floor(&self) -> u64 {
        super::Mail::lock(&self.mail).floor.records()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One step's records under the view 1.
    fn came(f: &mut Floor, frames: u64) {
        f.came(frames, Some(1), Some(1));
    }

    // Break it catches: a floor of the last step alone (one short step would hold the next), records held counted
    // again when the set is finally taken, a hold longer than one step, or a floor above one where the steps bring a
    // record or less.
    #[test]
    fn the_floor_is_nine_tenths_of_the_records_a_step_brings() {
        let mut f = Floor::default();
        for _ in 0..64 {
            came(&mut f, 100);
            assert!(!f.holds(100));
            f.taken();
        }
        assert_eq!(f.records(), 90, "nine tenths of 100");
        // a short set: held once, then shown with what came; the 40 held count once
        came(&mut f, 40);
        assert!(f.holds(40), "40 of 90: held");
        came(&mut f, 140);
        assert!(!f.holds(140));
        f.taken();
        assert_eq!(f.records(), 84, "40 and 100 in two steps, each counted once (twice: 88)");
        // held one step at most, whatever came
        came(&mut f, 10);
        assert!(f.holds(10));
        came(&mut f, 10);
        assert!(!f.holds(10), "the step's deadline: shown");
        f.taken();
        // one record a step or less: nothing held
        let mut f = Floor::default();
        for _ in 0..64 {
            came(&mut f, 1);
            f.taken();
        }
        assert!(f.records() <= 1 && !f.holds(1));
    }

    // Break it catches: a floor kept across a new view (a time base from 100 records a step to 1 held every other step
    // for about a second while the floor fell), or the records of a set of the old view counted under the new one.
    #[test]
    fn a_new_view_learns_the_floor_anew() {
        let mut f = Floor::default();
        for _ in 0..64 {
            came(&mut f, 100);
            f.taken();
        }
        assert_eq!(f.records(), 90);
        f.came(300, Some(1), Some(2));
        assert_eq!(f.records(), 0, "the old view's set counts none under the new one");
        f.taken();
        f.came(1, Some(2), Some(2));
        assert!(f.records() <= 1 && !f.holds(1), "one record a step under the new view: nothing held");
    }

    // Break it catches: a set held under a persistence that adds to the picture, a set of another view held (the merge
    // leaves it out), or an empty set held.
    #[test]
    fn only_a_set_of_the_view_that_replaces_the_picture_is_held() {
        let mut f = Floor::default();
        for _ in 0..64 {
            came(&mut f, 100);
            f.taken();
        }
        assert!(!f.holds_set(20, Some(1), Some(1), false), "a longer persistence");
        assert!(!f.holds_set(20, Some(0), Some(1), true), "another view");
        assert!(!f.holds_set(0, Some(1), Some(1), true), "nothing to show");
        assert!(f.holds_set(20, Some(1), Some(1), true));
        assert!(f.enough(Some(90)) && !f.enough(Some(89)) && !f.enough(None));
    }
}
