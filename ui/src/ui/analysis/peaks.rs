// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The rows of the spectrum's peak list and its numbered markers, kept from update to update. On a noisy spectrum the
//! strongest lines of one update (`spectrum::rank_lines`) are not those of the next; listed as they come, the rows and
//! the marker numbers jump. Here a line that comes up is listed once it has been seen for `QUALIFY_S`, a listed line no
//! longer seen keeps its row and its last values for `RELEASE_S`, and a line of an update is the line of the update
//! before that lies within max(2 points, RBW / 2) of it. The values are the newest, not smoothed. Sorted by level, two
//! rows change places only when their levels differ by more than `LEVEL_DB`. The first update of a source, a view and
//! a frequency grid lists its lines at once: there is no row yet that could jump.
//!
//! A listed line has a number, the one of its marker on the trace. Sorted by frequency the numbers are the rows from the
//! top, so they read from left to right and change only when a line is listed or goes. Sorted by level a line keeps its
//! number while it is listed, also when its row moves or the order is switched to level: the marker stays with its
//! line. A new line takes the smallest number that is free.
//!
//! The list keeps a row free for as many lines as were listed at once since the start (`kept`): a line that goes leaves
//! its row empty, so what is drawn under the rows does not move up and down with the lines.
//!
//! The time is the UI's clock (`Ui::now`), handed in; `Ui::azr.peaks` keeps the raw lines of the last update.

use super::WaveId;
use crate::{gfx::Rgb, ui::DIM};
use oos_dsp::spectrum::{Marker, Spectrum};

/// A line is seen this long before it is listed, s.
pub(in crate::ui) const QUALIFY_S: f64 = 1.0;
/// A listed line keeps its row this long after it was last seen, s.
pub(in crate::ui) const RELEASE_S: f64 = 1.0;
/// Rows sorted by level change places only when the lower one is this much stronger, dB.
const LEVEL_DB: f64 = 1.0;
/// Rows at most, as many as an update finds.
const ROWS: usize = crate::ui::panes::PEAKS_MAX;
/// Lines kept at most, listed or still being seen.
const KEEP: usize = 2 * ROWS;
/// The number of a line listed just now, until `sort` gives it its own.
const NEW: usize = usize::MAX;

#[derive(Clone, Copy, Debug)]
struct Line {
    m: Marker,
    /// first seen
    since: f64,
    /// its number while listed (`1..=ROWS`), 0 while still being seen
    n: usize,
    /// missing since
    gone: Option<f64>,
}

/// A row of the list: the number of its marker, its values, and whether it is held (missing, with its last values).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::ui) struct Row {
    pub(in crate::ui) n: usize,
    pub(in crate::ui) m: Marker,
    pub(in crate::ui) held: bool,
}

impl Row {
    /// `c` for a line that is there, dim for a held one.
    pub(in crate::ui) fn ink(&self, c: Rgb) -> Rgb {
        if self.held {
            DIM
        } else {
            c
        }
    }
}

/// What the lines belong to: the source, the pane (or the view), the start and the step of the frequency grid.
type Key = (WaveId, bool, f64, f64);

/// The lines of the list, in its order.
#[derive(Default)]
pub(in crate::ui) struct Tracker {
    lines: Vec<Line>,
    key: Option<Key>,
    now: f64,
    by_level: bool,
    /// the most rows listed at once since the start
    kept: usize,
}

impl Tracker {
    /// No spectrum: the next one starts afresh.
    pub(in crate::ui) fn clear(&mut self) {
        self.lines.clear();
        self.key = None;
        self.kept = 0;
    }

    /// Rows the list keeps free: the most it listed at once since the start, empty rows included.
    pub(in crate::ui) fn kept(&self) -> usize {
        self.kept
    }

    /// The settings changed: the rows kept free shrink to the lines listed now, which keep their rows and numbers.
    pub(in crate::ui) fn fit(&mut self) {
        self.kept = self.rows().count();
    }

    /// The rows of the list in its order, a line that went missing a moment ago with its last values.
    pub(in crate::ui) fn rows(&self) -> impl Iterator<Item = Row> + '_ {
        self.lines.iter().filter(|l| l.listed()).map(|l| Row { n: l.n, m: l.m, held: l.gone.is_some() })
    }

    /// The order of the list: by frequency or by level. A new order sorts the rows at once.
    pub(in crate::ui) fn order(&mut self, by_level: bool) {
        if by_level != self.by_level {
            self.by_level = by_level;
            self.sort(true);
        }
    }

    /// The lines `found` in the spectrum `sp` of `source`, in the pane or the view, at `now`.
    pub(in crate::ui) fn update(&mut self, source: WaveId, pane: bool, sp: &Spectrum, found: &[Marker], now: f64) {
        let key = (source, pane, sp.f0, sp.df);
        let fresh = self.key != Some(key) || now < self.now;
        if fresh {
            self.clear();
            self.key = Some(key);
        }
        self.now = now;
        self.expire();
        // every pair within reach; listed lines choose first, then the nearest pairs
        let reach = (2.0 * sp.df).max(0.5 * sp.rbw);
        let mut pairs = Vec::new();
        for (i, l) in self.lines.iter().enumerate() {
            for (j, m) in found.iter().enumerate().filter(|(_, m)| valid(m)) {
                let d = (l.m.f - m.f).abs();
                if d <= reach {
                    pairs.push((!l.listed(), d, i, j));
                }
            }
        }
        pairs.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let (mut seen, mut used) = (vec![false; self.lines.len()], vec![false; found.len()]);
        for (_, _, i, j) in pairs {
            if !seen[i] && !used[j] {
                (seen[i], used[j]) = (true, true);
                self.lines[i].m = found[j];
                self.lines[i].gone = None;
            }
        }
        // a listed line not seen is held, one still being seen starts again
        let mut seen = seen.into_iter();
        self.lines.retain_mut(|l| {
            let hit = seen.next().unwrap_or(false);
            if !hit {
                l.gone.get_or_insert(now);
            }
            hit || l.listed()
        });
        for (_, m) in found.iter().enumerate().filter(|(j, m)| !used[*j] && valid(m)) {
            if self.lines.len() < KEEP {
                let since = if fresh { now - QUALIFY_S } else { now };
                self.lines.push(Line { m: *m, since, n: 0, gone: None });
            }
        }
        self.settle(fresh);
    }

    /// The clock without a new spectrum (Stop, Single, a spectrum still being computed): lines qualify and go.
    pub(in crate::ui) fn tick(&mut self, now: f64, by_level: bool) {
        if now < self.now {
            self.clear();
        }
        self.now = now;
        self.order(by_level);
        self.expire();
        self.settle(false);
    }

    fn expire(&mut self) {
        let now = self.now;
        self.lines.retain(|l| l.gone.is_none_or(|t| now - t < RELEASE_S));
    }

    /// Lists the lines seen long enough while there is a row for them, sorts, and numbers the rows.
    fn settle(&mut self, force: bool) {
        let mut rows = self.lines.iter().filter(|l| l.listed()).count();
        for l in self.lines.iter_mut() {
            if !l.listed() && rows < ROWS && self.now - l.since >= QUALIFY_S {
                // listed; its number follows once its row is known
                l.n = NEW;
                rows += 1;
            }
        }
        self.kept = self.kept.max(rows);
        self.sort(force);
    }

    /// By frequency; by level with `LEVEL_DB` between neighbours that change places, none when `force`. Then the
    /// numbers: by frequency the rows from the top, by level the smallest free one for a line listed just now.
    fn sort(&mut self, force: bool) {
        if !self.by_level {
            self.lines.sort_by(|a, b| a.m.f.total_cmp(&b.m.f));
            for (k, l) in self.lines.iter_mut().filter(|l| l.listed()).enumerate() {
                l.n = k + 1;
            }
            return;
        }
        let margin = if force { 0.0 } else { LEVEL_DB };
        // each swap takes away one pair in the wrong order, so the passes end
        let mut swapped = true;
        while swapped {
            swapped = false;
            for j in 1..self.lines.len() {
                if self.lines[j].m.dbv > self.lines[j - 1].m.dbv + margin {
                    self.lines.swap(j - 1, j);
                    swapped = true;
                }
            }
        }
        let mut taken = [false; ROWS + 1];
        for l in self.lines.iter().filter(|l| (1..=ROWS).contains(&l.n)) {
            taken[l.n] = true;
        }
        for l in self.lines.iter_mut().filter(|l| l.n == NEW) {
            // at most `ROWS` lines are listed, so a number is free
            let free = (1..=ROWS).find(|&k| !taken[k]).unwrap_or(ROWS);
            (l.n, taken[free]) = (free, true);
        }
    }
}

impl Line {
    fn listed(&self) -> bool {
        self.n > 0
    }
}

fn valid(m: &Marker) -> bool {
    m.f.is_finite() && m.f > 0.0 && m.dbv.is_finite()
}

#[cfg(test)]
#[path = "peaks_tests.rs"]
mod tests;
