// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What the picture of a screen step showed, for `:SYSTem:PIPeline:PICTures?` (ADR 0088 decision 7): its kind
//! (`stages::Picture`), the latency of the batches its merge took, and under minimum persistence the records a new
//! picture holds, all of them and those of a picture on time (`stages::on_time`).

use super::*;

/// What a live step drew (`Ui::step_live`): a newly acquired frame drawn, the workers held a batch at the merge (late),
/// the latency of the oldest batch merged in nanoseconds, and the earliest step a merged batch was meant for
/// (`drawpipe::Merged::target`).
pub(super) type Drew = (bool, bool, Option<u64>, Option<u64>);

impl Ui {
    /// The step's picture counted: `session` a recording session's step, `shows` a waveform to show, under persistence
    /// `persist` (0: minimum), from what the live step drew (`drew`; nothing for another step). A new picture under
    /// minimum persistence adds the records it grades with (`Grade::frames`: of the set the step's merge took,
    /// `Merged::frames`, and those the screen drew itself, `step_rates`), on time unless that set was meant for an
    /// earlier step.
    pub(super) fn count_picture(&mut self, session: bool, shows: bool, persist: f32, drew: Drew) {
        let (fresh, late, latency, target) = drew;
        let picture = crate::stages::Picture::of(session, fresh, shows, late);
        crate::stages::pictures().add(picture, latency);
        self.counts.picture = Some(picture);
        let minimum = persist == 0.0 && picture == crate::stages::Picture::New;
        self.counts.picture_records = minimum.then_some(self.grade.frames);
        self.counts.picture_on_time = minimum && crate::stages::on_time(target);
        crate::stages::pictures().records(self.counts.picture_records, self.counts.picture_on_time);
    }
}
