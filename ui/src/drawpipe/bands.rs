// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Bands of one picture (draw-pipeline plan, step 6): on the codes route (`draw_frame_codes`) a batch is drawn into one
//! picture split into bands of columns (`Bands`), whoever draws its frames, instead of a full picture per drawer. A
//! drawer refines a frame once (the trigger, the statistics), then draws its lanes into each band they reach in turn
//! (`Picture::band_indices`), each band under its own lock, starting at a band of its own so the drawers rarely meet
//! (`Bands::draw`). A band's columns are the whole picture's (`fastdraw::deposit_lanes_band`: boundaries in global
//! columns), so the bands put together are the picture `draw_frame` draws, pixel for pixel. At the barrier the bands go
//! into one set for the screen (`Bands::gather`) and to the mailbox's spares for the next batch. The memory a batch
//! draws into is one picture however many drawers draw it. With the zoom on, the zoom picture is a second set of bands
//! of the same batch (step 9), drawn from the same codes under the zoom's mapping and put together into the set's zoom
//! maps. Each band keeps the rows its maps were drawn into (the dirty fold, step 5: `fold::Rows`), and only those are
//! put together. Dots go into the bands the same way (step 7), each band taking the samples of its global columns
//! (`fastdraw::deposit_dots_codes_band`).

use super::fold::Rows;
use super::maps::move_map;
use super::{ledger::Charge, Acc, Dims, Mail};
use crate::board::lock;
use crate::fastdraw::Lane;
use crate::model::NCH;
use std::ops::Range;
use std::sync::{Mutex, TryLockError};
use std::time::Instant;

/// Columns of a band at most: four bands across the 970 columns of the picture (draw-pipeline plan, "Splitting the
/// work"; one per little core of the DHO800/DHO900).
pub(super) const BAND_COLS: usize = 243;

/// The bands of a picture `w` columns wide: `BAND_COLS` columns each, the last the rest.
pub(super) fn columns(w: usize) -> impl Iterator<Item = Range<usize>> {
    (0..w).step_by(BAND_COLS).map(move |c| c..(c + BAND_COLS).min(w))
}

/// A band: its columns of the picture, the maps of its channels and the rows of each that may hold counts.
type Band = (Range<usize>, Mutex<([Vec<u16>; NCH], [Rows; NCH])>);

/// A `w` x `h` picture in bands: per band its columns and the maps of the channels on, `columns.len()` x `h` each,
/// row-major.
pub(super) struct Picture {
    w: usize,
    h: usize,
    bands: Vec<Band>,
}

impl Picture {
    pub(super) fn new((w, h): (usize, usize)) -> Picture {
        let bands =
            columns(w).map(|c| (c, Mutex::new((std::array::from_fn(|_| Vec::new()), Default::default())))).collect();
        Picture { w, h, bands }
    }

    /// The maps of the channels `used` there (cleared: a gather leaves them so).
    pub(super) fn fill(&mut self, used: &[bool; NCH]) {
        for (cols, maps) in &mut self.bands {
            let maps = &mut maps.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).0;
            for (map, &on) in maps.iter_mut().zip(used) {
                if on && map.is_empty() {
                    *map = vec![0; cols.len() * self.h];
                }
            }
        }
    }

    /// Project each lane once, then merge its band range with the other lanes. Walk only the union, in the
    /// drawer's rotated order. The ranges are stack data, not a scan of the picture's bands.
    pub(super) fn band_indices(&self, lanes: &[Option<Lane>; NCH], start: usize) -> impl Iterator<Item = usize> {
        let mut ranges: [Range<usize>; NCH] = std::array::from_fn(|c| {
            let Some(l) = &lanes[c] else { return 0..0 };
            if l.codes.n == 0 || l.map.x_per_sample <= 0.0 {
                return 0..0;
            }
            match l.map.reached(l.codes.n, 0..self.w) {
                Some(r) if !r.is_empty() => r.start / BAND_COLS..r.end.div_ceil(BAND_COLS),
                _ => 0..0,
            }
        });
        ranges.sort_unstable_by_key(|r| r.start);
        let mut end = 0;
        for r in &mut ranges {
            r.start = r.start.max(end).min(r.end);
            end = end.max(r.end);
        }
        let start = start % self.bands.len().max(1);
        ranges
            .clone()
            .into_iter()
            .flat_map(move |r| r.start.max(start)..r.end)
            .chain(ranges.into_iter().flat_map(move |r| r.start..r.end.min(start)))
    }

    /// One frame's `lanes` into reached bands, as lines or as `dots`, from band `start` on: a band another drawer
    /// holds is taken after the others. The rows Dots can take are worked out once for the frame (`fold::dots_rows`).
    pub(super) fn draw(&self, lanes: &[Option<Lane>; NCH], start: usize, dots: bool) {
        let dot_rows = dots.then(|| super::fold::dots_rows(lanes, self.h));
        let draw = |i: usize, (maps, rows): &mut ([Vec<u16>; NCH], [Rows; NCH])| {
            let cols = self.bands[i].0.clone();
            let added = match &dot_rows {
                Some(added) => {
                    for (map, lane) in maps.iter_mut().zip(lanes) {
                        if let Some(l) = lane {
                            crate::fastdraw::deposit_dots_codes_band(map, cols.clone(), self.h, &l.codes, &l.map, 24);
                        }
                    }
                    added.clone()
                }
                None => crate::fastdraw::deposit_lanes_band(maps, cols, self.h, lanes, 24),
            };
            for (rows, r) in rows.iter_mut().zip(added) {
                rows.add(r);
            }
        };
        // the bands held by another drawer, by index (a picture is at most 64 bands wide; any further band waits)
        let mut later = 0u64;
        for i in self.band_indices(lanes, start) {
            match self.bands[i].1.try_lock() {
                Ok(mut m) => draw(i, &mut m),
                Err(TryLockError::WouldBlock) if i < 64 => later |= 1 << i,
                Err(TryLockError::WouldBlock) => draw(i, &mut lock(&self.bands[i].1)),
                Err(TryLockError::Poisoned(e)) => panic!("a band's drawer panicked: {}", e),
            }
        }
        while later != 0 {
            let i = later.trailing_zeros() as usize;
            later &= later - 1;
            draw(i, &mut lock(&self.bands[i].1));
        }
    }

    /// The bands added into the maps `into` of the whole picture (the channels `used`), and cleared, over the rows
    /// they were drawn into, which widen `rows`.
    pub(super) fn gather(&mut self, into: &mut [Vec<u16>; NCH], rows: &mut [Rows; NCH], used: &[bool; NCH]) {
        for (cols, maps) in &mut self.bands {
            let (maps, drawn) = maps.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
            for c in (0..NCH).filter(|&c| used[c]) {
                let r = std::mem::take(&mut drawn[c]);
                add_band(&mut into[c], self.w, cols.clone(), &mut maps[c], r);
                rows[c].join(r);
            }
        }
    }
}

/// What the frames drawn into bands counted: frames, the ones that found their trigger, the trigger statistics.
#[derive(Default)]
pub(super) struct Counts {
    pub frames: u64,
    pub triggered: u64,
    pub edges: [u64; 4],
    pub off: (f64, f64),
}

impl Counts {
    fn add(&mut self, o: &Counts) {
        (self.frames, self.triggered) = (self.frames + o.frames, self.triggered + o.triggered);
        for (a, b) in self.edges.iter_mut().zip(o.edges) {
            *a += b;
        }
        self.off = (self.off.0 + o.off.0, self.off.1.max(o.off.1));
    }
}

/// One picture of a batch in bands of columns, drawn under view generation `gen`: the main picture and, with the zoom
/// on, the zoom picture, each with the maps of the channels on (`used`); what its frames counted; its charge to
/// `Owner::Contribution` (a set drawn into, `ledger`; one for both pictures, as a drawer's own set).
pub(super) struct Bands {
    pub gen: u64,
    used: [bool; NCH],
    main: Picture,
    zoom: Option<Picture>,
    counts: Mutex<Counts>,
    charge: Option<Charge>,
}

impl Bands {
    /// Bands for view `gen` of the main and zoom pictures `dims` (the zoom (1, 1) when off: no zoom bands) with the
    /// channels `used` on, from `spare` when it has the sizes, cleared, charged with `charge`.
    pub fn new(spare: Option<Bands>, gen: u64, dims: Dims, used: [bool; NCH], charge: Charge) -> Bands {
        let mut b = match spare {
            Some(b) if b.dims() == dims => b,
            _ => {
                let zoom = (dims.1 != (1, 1)).then(|| Picture::new(dims.1));
                let (counts, charge) = (Default::default(), None);
                Bands { gen, used: [false; NCH], main: Picture::new(dims.0), zoom, counts, charge }
            }
        };
        b.main.fill(&used);
        if let Some(z) = &mut b.zoom {
            z.fill(&used);
        }
        (b.gen, b.used, b.charge) = (gen, used, Some(charge));
        *b.counts.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner) = Counts::default();
        b
    }

    /// The sizes of the main and the zoom pictures ((1, 1) for the zoom without its bands), as `View::dims`.
    pub fn dims(&self) -> Dims {
        ((self.main.w, self.main.h), self.zoom.as_ref().map_or((1, 1), |z| (z.w, z.h)))
    }

    /// One frame's `lanes` (the channels on, mapped on the whole main picture) into each band they reach, as lines or
    /// as `dots` (step 7), from band `start` on: a band another drawer holds is taken after the others. Cost: the
    /// column pass of the frame (Dots: its samples), split over the bands it reaches, and a lock per band reached.
    pub fn draw(&self, lanes: &[Option<Lane>; NCH], start: usize, dots: bool) {
        self.main.draw(lanes, start, dots);
    }

    /// `draw` into the zoom picture's bands, the `lanes` mapped on the whole zoom picture; nothing without them.
    pub fn draw_zoom(&self, lanes: &[Option<Lane>; NCH], start: usize, dots: bool) {
        if let Some(z) = &self.zoom {
            z.draw(lanes, start, dots);
        }
    }

    /// What a drawer's frames counted, added.
    pub fn count(&self, c: &Counts) {
        lock(&self.counts).add(c);
    }

    /// The batch whole (the barrier): its bands put together into a set for the screen (`publish`), from `spare` when
    /// it has the size, with the batch's `record` and when it was `fed`; the set takes the charge. None when no frame
    /// was drawn into them (the charge goes back). The bands are left to be reused.
    pub fn gather(
        &mut self,
        spare: Option<Acc>,
        record: Option<&std::sync::Arc<super::record::Record>>,
        fed: Instant,
    ) -> Option<Acc> {
        let counts = std::mem::take(self.counts.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner));
        if counts.frames == 0 {
            if let Some(c) = self.charge.take() {
                c.release();
            }
            return None;
        }
        let dims = self.dims();
        let mut a = match spare {
            Some(mut a) if a.dims() == dims => {
                a.reset(self.gen);
                a
            }
            _ => Acc::new(self.gen, dims),
        };
        a.used = self.used;
        self.main.gather(&mut a.ph.map, &mut a.rows, &self.used);
        if let Some(z) = &mut self.zoom {
            z.gather(&mut a.phz.map, &mut a.zrows, &self.used);
        }
        (a.frames, a.triggered, a.edges, a.off) = (counts.frames, counts.triggered, counts.edges, counts.off);
        a.oldest = Some(fed);
        a.note(record);
        a.charge = self.charge.take();
        Some(a)
    }
}

/// The band `band` (its `cols` of a picture `w` wide) added into the row-major `map`, and cleared, over its rows
/// `rows` only: there its blocks with counts are read and written once (`move_map`), the other rows not at all.
fn add_band(map: &mut [u16], w: usize, cols: Range<usize>, band: &mut [u16], rows: Rows) {
    let bw = cols.len();
    if bw == 0 {
        return;
    }
    for r in rows.range() {
        let row = &mut band[r * bw..(r + 1) * bw];
        move_map(&mut map[r * w + cols.start..r * w + cols.end], row);
    }
}

impl Mail {
    /// Band sets kept for reuse at most: a few batches in flight.
    pub(super) const BAND_SPARES: usize = 4;

    /// Bands for view `gen` of the main and zoom pictures `dims` with the channels `used` on, charged as a
    /// contribution first (one picture for the batch, whoever draws it); None when the ledger refuses that charge.
    pub(super) fn take_bands(&mut self, gen: u64, dims: Dims, used: [bool; NCH]) -> Option<Bands> {
        let charge = self.ledger.charge(crate::drawpipe::ledger::Owner::Contribution)?;
        let i = self.bands.iter().position(|b| b.dims() == dims);
        let spare = i.map(|i| self.bands.swap_remove(i));
        #[cfg(test)]
        {
            self.band_sets += 1;
        }
        Some(Bands::new(spare, gen, dims, used, charge))
    }

    /// Bands put together into their set (`Bands::gather`, the batch whole) and kept for the next batch. Spares of other
    /// sizes (the view before the zoom went on, off or changed size) are let go: `take_bands` would never reuse them.
    pub(super) fn keep_bands(&mut self, b: Bands) {
        let dims = b.dims();
        self.bands.retain(|s| s.dims() == dims);
        if self.bands.len() < Self::BAND_SPARES {
            self.bands.push(b);
        }
    }
}
