// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The dirty fold (draw-pipeline plan, step 5): each map of a drawers' set keeps the rows that may hold counts
//! (`Rows`), widened by every drawing that adds to it (the line kernels return the rows they added to, the Dots take
//! the rows of their extremes: `dots_rows`, the sparse and record paths the rows of their spans: `wave::draw_trace`).
//! The folds that move a set into another (`Acc::add`: a drawer's set into
//! its batch's, a whole batch into the set for the screen), the merge into the screen's picture, the bands put together
//! at the barrier and the clear of a set for reuse (`Acc::reset`) go over those rows only, instead of every block of
//! every map. A trace covers a few rows of a picture 448 high: the rows it leaves out are neither read nor written.
//! Within the rows, the blocks without counts are only read, as before (`maps`). A map whose rows are not known (drawn
//! by the decoded Dots or the dense pairs, or the screen's picture given back by a merge) counts as dirty in every
//! row.

use super::maps::{add_map, clear_map, move_map, BLOCK};
use super::{Acc, Mail, HELD_BATCHES};
use crate::board::pipe::{Cause, Counters};
use crate::fastdraw::Lane;
use crate::model::NCH;
use std::ops::Range;
use std::sync::Mutex;

/// Rows `lo..hi` of a map that may hold counts; none when empty. Outside them the map is zero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Rows {
    lo: u32,
    hi: u32,
}

impl Rows {
    /// Every row of a map `h` high.
    pub fn all(h: usize) -> Rows {
        Rows { lo: 0, hi: h as u32 }
    }

    pub fn is_empty(&self) -> bool {
        self.lo >= self.hi
    }

    /// Widened to hold rows `r` too.
    pub fn add(&mut self, r: Range<usize>) {
        if r.is_empty() {
            return;
        }
        let (lo, hi) = (r.start as u32, r.end as u32);
        *self = if self.is_empty() { Rows { lo, hi } } else { Rows { lo: self.lo.min(lo), hi: self.hi.max(hi) } };
    }

    /// Widened to hold `o`'s rows.
    pub fn join(&mut self, o: Rows) {
        self.add(o.range());
    }

    pub fn range(&self) -> Range<usize> {
        if self.is_empty() {
            0..0
        } else {
            self.lo as usize..self.hi as usize
        }
    }

    /// The pixels of these rows in a row-major map `w` wide of `len` pixels, widened to whole blocks of `BLOCK` from
    /// the map's start: a fold over them sees the blocks a fold over the whole map would, and adds the same pixels.
    fn pixels(&self, w: usize, len: usize) -> Range<usize> {
        let r = self.range();
        let a = (r.start * w / BLOCK * BLOCK).min(len);
        let b = ((r.end * w).div_ceil(BLOCK) * BLOCK).min(len);
        a..b.max(a)
    }
}

/// `dst` += `src` over the rows `rows` of `src` (a map `w` wide): `add_map` of those rows. Returns the pixels of the
/// blocks it added, as `add_map` over the whole map.
pub(super) fn add_rows(dst: &mut [u16], src: &[u16], rows: Rows, w: usize) -> u64 {
    let p = rows.pixels(w, src.len().min(dst.len()));
    add_map(&mut dst[p.clone()], &src[p])
}

/// `dst` += `src` and `src` zeroed, over the rows `rows` of `src`: `move_map` of those rows.
pub(super) fn move_rows(dst: &mut [u16], src: &mut [u16], rows: Rows, w: usize) {
    let p = rows.pixels(w, src.len().min(dst.len()));
    move_map(&mut dst[p.clone()], &mut src[p]);
}

/// The rows `rows` of `m` cleared: `clear_map` of those rows.
pub(super) fn clear_rows(m: &mut [u16], rows: Rows, w: usize) {
    let p = rows.pixels(w, m.len());
    clear_map(&mut m[p]);
}

/// The rows the Dots of `lanes` (`fastdraw::deposit_dots_codes`, by channel) can take on a map `h` high: for each lane
/// from the row of its smallest to that of its largest volts, clamped to the map. The board's mapping is monotone, and
/// so is the row of a volt (a multiply, an add and a rounding, the expression of the Dots' row table), so every
/// sample's row lies between. The extremes come from one vector pass over the read-out for all lanes
/// (`lane_extremes`) where they share its words, else from one a lane (`Codes::extremes`). Tracking the rows sample by
/// sample in the Dots loop cost noisy Dots a third more on the host; a pass a lane at four channels an eighth.
pub(super) fn dots_rows(lanes: &[Option<Lane>; NCH], h: usize) -> [Range<usize>; NCH] {
    use crate::board::Board;
    use crate::fastdraw::whole::Samples;
    let first = lanes.iter().flatten().next().map(|l| &l.codes);
    let shared = first.and_then(|c| {
        let w = c.words?;
        let same = |l: &Lane| {
            let d = &l.codes;
            d.words.is_some_and(|x| std::ptr::eq(x, w)) && (d.stride, d.n) == (c.stride, c.n) && d.word < c.stride
        };
        (c.stride <= 8 && w.len() == c.n * c.stride && lanes.iter().flatten().all(same)).then_some((w, c.stride, c.n))
    });
    let (mut lo, mut hi) = ([0u16; 8], [0u16; 8]);
    if let Some((w, stride, n)) = shared {
        (crate::board::board().kernels().lane_extremes)(w, stride, 0, n, &mut lo, &mut hi);
    }
    std::array::from_fn(|c| {
        let Some(l) = &lanes[c] else { return 0..0 };
        let v = &l.codes;
        if v.n == 0 || h == 0 {
            return 0..0;
        }
        let (a, b) = match shared {
            Some(_) => ((v.volt)(lo[v.word], v.affine), (v.volt)(hi[v.word], v.affine)),
            None => v.extremes(0, v.n),
        };
        volt_rows((a, b), v, &l.map, h)
    })
}

/// The rows of the volts `a` to `b` of channel `v` under `m` on a map `h` high, clamped to it; every row where the
/// mapping is not finite.
fn volt_rows((a, b): (f32, f32), v: &crate::fastdraw::Codes, m: &crate::fastdraw::Map, h: usize) -> Range<usize> {
    if ![v.affine.0, v.affine.1, m.y_per_volt, m.y0].iter().all(|x| x.is_finite()) {
        return 0..h;
    }
    let (ya, yb) = ((a * m.y_per_volt + m.y0).round(), (b * m.y_per_volt + m.y0).round());
    let (a, b) = (ya.min(yb), ya.max(yb));
    if !(a <= b) {
        return 0..h;
    }
    let (a, b) = (a.max(0.0), b.min(h as f32 - 1.0));
    if a > b {
        return 0..0;
    }
    a as usize..b as usize + 1
}

impl Acc {
    /// Empty again, keeping the maps' memory: only the rows that may hold counts are cleared.
    pub(super) fn reset(&mut self, gen: u64) {
        let (w, zw) = (self.ph.w, self.phz.w);
        for c in 0..NCH {
            self.used[c] = false;
            clear_rows(&mut self.ph.map[c], std::mem::take(&mut self.rows[c]), w);
            clear_rows(&mut self.phz.map[c], std::mem::take(&mut self.zrows[c]), zw);
        }
        self.folds.clear();
        self.newest.clear();
        (self.gen, self.frames, self.triggered, self.edges, self.off) = (gen, 0, 0, [0; 4], (0.0, 0.0));
        self.oldest = None;
        self.records.clear();
        self.batches = 0;
    }

    /// Every map dirty in every row: its counts are not tracked (the screen's picture given back by a merge).
    pub(super) fn all_dirty(&mut self) {
        self.rows = [Rows::all(self.ph.h); NCH];
        self.zrows = [Rows::all(self.phz.h); NCH];
    }

    /// `o` added: its maps (the ones it uses, over their dirty rows), statistics (of the newer epoch, `add_stats`) and
    /// counts. Its maps are zero afterwards. Its records and the statistics of its newest records are moved, the longer
    /// list kept: a publication into a set for the screen that holds many batches costs its own batch's, not the held
    /// set's (`fold` adds the set taken out to the batch's maps).
    pub(super) fn add(&mut self, o: &mut Acc) {
        let (w, zw) = (self.ph.w, self.phz.w);
        for c in (0..NCH).filter(|&c| o.used[c]) {
            let (r, zr) = (std::mem::take(&mut o.rows[c]), std::mem::take(&mut o.zrows[c]));
            move_rows(&mut self.ph.map[c], &mut o.ph.map[c], r, w);
            move_rows(&mut self.phz.map[c], &mut o.phz.map[c], zr, zw);
            self.rows[c].join(r);
            self.zrows[c].join(zr);
            self.used[c] = true;
        }
        self.add_stats(o);
        self.frames += o.frames;
        self.triggered += o.triggered;
        for (a, b) in self.edges.iter_mut().zip(o.edges) {
            *a += b;
        }
        self.off = (self.off.0 + o.off.0, self.off.1.max(o.off.1));
        self.oldest = super::oldest(self.oldest, o.oldest);
        if self.records.len() < o.records.len() {
            std::mem::swap(&mut self.records, &mut o.records);
        }
        std::mem::take(&mut o.records).iter().for_each(|r| self.note(Some(r)));
        self.batches += std::mem::take(&mut o.batches);
    }
}

/// Drawn maps folded into a slot of `mail` (`Mail::slot`: those staged for batch `id`, or with None the set the UI
/// takes next), and returns maps to draw the next ones into. The set there is taken out and added to outside the
/// lock, on the drawer's core; meanwhile the UI finds the mailbox without it (those frames come with the next merge),
/// and a set another drawer puts in is folded too. Of two sets of different mappings the older one's maps are dropped
/// (the UI drops them anyway), its statistics kept by their epoch and settings (`stats_epoch`).
pub(super) fn fold(mail: &Mutex<Mail>, id: Option<u64>, mut a: Acc, counters: &Counters) -> Option<Acc> {
    // the maps of the last set folded in (returned for the next drawing), and one more kept at the next look
    let (mut free, mut extra): (Option<Acc>, Option<Acc>) = (None, None);
    loop {
        let mut other = {
            let mut mb = Mail::lock(mail);
            if let Some(x) = extra.take() {
                mb.keep(x);
            }
            match mb.slot(id).take() {
                // the set for the screen full: the batch is refused, the set stays as it is
                Some(o) if id.is_none() && o.gen == a.gen && o.batches + a.batches > HELD_BATCHES => {
                    *mb.slot(id) = Some(o);
                    counters.exclude_from(&counters.drawing, Cause::NoBuffer, a.frames);
                    mb.keep(a);
                    return free.or_else(|| mb.spare.pop());
                }
                Some(o) if o.gen == a.gen && o.dims() == a.dims() => {
                    #[cfg(test)]
                    {
                        mb.folds += 1;
                    }
                    o
                }
                o => {
                    let (mut keep, old) = match o {
                        Some(o) if o.gen > a.gen => (o, Some(a)),
                        o => (a, o),
                    };
                    if let Some(mut old) = old {
                        // its maps are left out, its statistics stay by their epoch and settings (`stats_epoch`)
                        keep.add_stats(&mut old);
                        counters.exclude_from(&counters.drawing, Cause::ObsoleteView, old.frames);
                        mb.keep(old);
                    }
                    *mb.slot(id) = Some(keep);
                    return free.or_else(|| mb.spare.pop());
                }
            }
        };
        a.add(&mut other);
        // its frames are in `a` now: one contribution less
        other.release();
        extra = free.replace(other);
    }
}
