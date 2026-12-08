// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Bands of one picture (draw-pipeline plan, step 6): on the codes route (`draw_frame_codes`) a batch is drawn into
//! one picture split into bands of columns (`Bands`), whoever draws its frames, instead of a full picture per drawer.
//! A drawer refines a frame once (the trigger, the statistics), then draws its lanes into every band in turn, each
//! band under its own lock, starting at a band of its own so the drawers rarely meet (`Bands::draw`). A band's columns
//! are the whole picture's (`fastdraw::deposit_lanes_band`: boundaries in global columns), so the bands put together
//! are the picture `draw_frame` draws, pixel for pixel. At the barrier the bands go into one set for the screen
//! (`Bands::gather`) and to the mailbox's spares for the next batch. The memory a batch draws into is one picture
//! however many drawers draw it.

use super::{add_map, clear_map, ledger::Charge, Acc, Mail};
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

/// A band: its columns of the picture and the maps of its channels.
type Band = (Range<usize>, Mutex<[Vec<u16>; NCH]>);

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

/// One picture of a batch in bands of columns, drawn under view generation `gen` on a `w` x `h` picture: per band its
/// columns and the maps of the channels on (`used`), `columns.len()` x `h` each, row-major; what its frames counted;
/// its charge to `Owner::Contribution` (a set drawn into, `ledger`).
pub(super) struct Bands {
    pub gen: u64,
    w: usize,
    h: usize,
    used: [bool; NCH],
    bands: Vec<Band>,
    counts: Mutex<Counts>,
    charge: Option<Charge>,
}

impl Bands {
    /// Bands for view `gen` of a `w` x `h` picture with the channels `used` on, from `spare` when it has the size,
    /// cleared, charged with `charge`.
    pub fn new(spare: Option<Bands>, gen: u64, (w, h): (usize, usize), used: [bool; NCH], charge: Charge) -> Bands {
        let mut b = match spare {
            Some(b) if (b.w, b.h) == (w, h) => b,
            _ => {
                let bands = columns(w).map(|c| (c, Mutex::new(std::array::from_fn(|_| Vec::new())))).collect();
                Bands { gen, w, h, used: [false; NCH], bands, counts: Default::default(), charge: None }
            }
        };
        for (cols, maps) in &mut b.bands {
            let maps = maps.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
            for (map, &on) in maps.iter_mut().zip(&used) {
                if on && map.is_empty() {
                    *map = vec![0; cols.len() * h];
                }
            }
        }
        (b.gen, b.used, b.charge) = (gen, used, Some(charge));
        *b.counts.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner) = Counts::default();
        b
    }

    /// The picture's size.
    pub fn dims(&self) -> (usize, usize) {
        (self.w, self.h)
    }

    /// One frame's `lanes` (the channels on, mapped on the whole picture) into every band, from band `start` on:
    /// a band another drawer holds is taken after the others. Cost: the column pass of the frame, split over the
    /// bands, and a lock per band.
    pub fn draw(&self, lanes: &[Option<Lane>; NCH], start: usize) {
        let n = self.bands.len();
        let draw = |i: usize, maps: &mut [Vec<u16>; NCH]| {
            crate::fastdraw::deposit_lanes_band(maps, self.bands[i].0.clone(), self.h, lanes, 24)
        };
        // the bands held by another drawer, by index (a picture is at most 64 bands wide; any further band waits)
        let mut later = 0u64;
        for i in (0..n).map(|k| (start + k) % n) {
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
        let dims = ((self.w, self.h), (1, 1));
        let mut a = match spare {
            Some(mut a) if a.dims() == dims => {
                a.reset(self.gen);
                a
            }
            _ => Acc::new(self.gen, dims),
        };
        a.used = self.used;
        for (cols, maps) in &mut self.bands {
            let maps = maps.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
            for c in (0..NCH).filter(|&c| self.used[c]) {
                add_band(&mut a.ph.map[c], self.w, cols.clone(), &mut maps[c]);
            }
        }
        a.clean = false;
        (a.frames, a.triggered, a.edges, a.off) = (counts.frames, counts.triggered, counts.edges, counts.off);
        a.oldest = Some(fed);
        a.note(record);
        a.charge = self.charge.take();
        Some(a)
    }
}

/// The band `band` (its `cols` of a picture `w` wide) added into the row-major `map`, and cleared: only its blocks
/// with counts are read twice and written (`add_map`, `clear_map`).
fn add_band(map: &mut [u16], w: usize, cols: Range<usize>, band: &mut [u16]) {
    let bw = cols.len();
    if bw == 0 {
        return;
    }
    for (r, row) in band.chunks_mut(bw).enumerate() {
        add_map(&mut map[r * w + cols.start..r * w + cols.end], row);
        clear_map(row);
    }
}

impl Mail {
    /// Band sets kept for reuse at most: a few batches in flight.
    pub(super) const BAND_SPARES: usize = 4;

    /// Bands for view `gen` of a `w` x `h` picture with the channels `used` on, charged as a contribution first (one
    /// picture for the batch, whoever draws it); None when the ledger refuses that charge.
    pub(super) fn take_bands(&mut self, gen: u64, dims: (usize, usize), used: [bool; NCH]) -> Option<Bands> {
        let charge = self.ledger.charge(crate::drawpipe::ledger::Owner::Contribution)?;
        let i = self.bands.iter().position(|b| b.dims() == dims);
        let spare = i.map(|i| self.bands.swap_remove(i));
        #[cfg(test)]
        {
            self.band_sets += 1;
        }
        Some(Bands::new(spare, gen, dims, used, charge))
    }

    /// Bands put together into their set (`Bands::gather`, the batch whole) and kept for the next batch.
    pub(super) fn keep_bands(&mut self, b: Bands) {
        if self.bands.len() < Self::BAND_SPARES {
            self.bands.push(b);
        }
    }
}
