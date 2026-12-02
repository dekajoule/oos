// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The one reservation ledger of the draw path (ADR 0088 decisions 1 and 2, ADR 0098): every live allocation is
//! charged to exactly one owner, each owner has its own bound, a charge is taken before the allocation is produced or
//! lent, and it is released only after the last reader is done and the allocation is back where it is reused. A
//! release that fails keeps its charge, so the ledger can always say whether a stopped run is torn down (`teardown`).
//!
//! Wired so far: the read-out buffers of the batches, charged to `Samples` while the deposit workers read them and to
//! `Transport` while they wait, back from the readers, for the board's next read (`Lent`, drawpipe.rs). Retained
//! records, contributions and the presentation are declared with no bound yet: nothing can be charged to them until
//! they are wired (draw-pipeline-plan.md, step 3a).

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

/// The owners of live allocations, each with its own lifetime and bound (ADR 0098).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// the source's storage between its readers and its next read: a read-out buffer back from the workers
    Transport,
    /// read-out samples lent, unchanged, to their readers (the deposit workers) until the last one is done
    Samples,
    /// records kept beyond their batch (the queue to the screen, the record of a STOP): not wired yet
    Retained,
    /// a drawer's maps not merged into the picture yet: not wired yet
    Contribution,
    /// the picture handed to the screen: not wired yet
    Presentation,
}

impl Owner {
    pub const ALL: [Owner; 5] =
        [Owner::Transport, Owner::Samples, Owner::Retained, Owner::Contribution, Owner::Presentation];

    /// Whether a charge of this owner keeps a stopped run from being torn down: work lent out of the source, which the
    /// next run's reads would reuse. The source's own storage, records kept on purpose and the picture on the screen
    /// stay with their owner across a STOP.
    pub fn blocks_start(self) -> bool {
        matches!(self, Owner::Samples | Owner::Contribution)
    }
}

/// The ledger: per owner its bound, what is charged, and the charges it refused; the releases that failed.
#[derive(Default)]
pub struct Ledger {
    bound: [AtomicUsize; Owner::ALL.len()],
    charged: [AtomicUsize; Owner::ALL.len()],
    refused: [AtomicU64; Owner::ALL.len()],
    failed: AtomicU64,
}

impl Ledger {
    /// A ledger that admits nothing until the bounds of its owners are declared (`declare`).
    pub fn new() -> Arc<Ledger> {
        Arc::default()
    }

    /// At most `n` allocations of `owner` live at once (the owner's policy). Charges already taken stay.
    pub fn declare(&self, owner: Owner, n: usize) {
        self.bound[owner as usize].store(n, Ordering::Relaxed);
    }

    pub fn bound(&self, owner: Owner) -> usize {
        self.bound[owner as usize].load(Ordering::Relaxed)
    }

    /// The allocations of `owner` charged and not released.
    pub fn charged(&self, owner: Owner) -> usize {
        self.charged[owner as usize].load(Ordering::Acquire)
    }

    /// Charges refused to `owner` for its bound.
    #[cfg(test)]
    pub fn refused(&self, owner: Owner) -> u64 {
        self.refused[owner as usize].load(Ordering::Relaxed)
    }

    /// Releases that failed: their charges stay.
    pub fn failed(&self) -> u64 {
        self.failed.load(Ordering::Relaxed)
    }

    /// One allocation of `owner`, charged before it is produced or lent; None (counted) while the owner is at its
    /// bound.
    pub fn charge(self: &Arc<Self>, owner: Owner) -> Option<Charge> {
        let (bound, charged) = (self.bound(owner), &self.charged[owner as usize]);
        match charged.try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < bound).then_some(n + 1)) {
            Ok(_) => Some(Charge { ledger: self.clone(), owner, open: true }),
            Err(_) => {
                self.refused[owner as usize].fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    /// The proof that a stopped run is torn down: no owner that `blocks_start` holds a charge. Else the first that
    /// does, with how many.
    pub fn teardown(&self) -> Result<(), (Owner, usize)> {
        match Owner::ALL.into_iter().filter(|o| o.blocks_start()).map(|o| (o, self.charged(o))).find(|c| c.1 > 0) {
            Some(held) => Err(held),
            None => Ok(()),
        }
    }
}

/// One charged allocation. It is given back by `release` only; dropped without it (or by `fail`), it stays charged:
/// a release that failed, counted in `Ledger::failed`.
#[must_use = "a charge is released explicitly; dropped, it stays charged"]
pub struct Charge {
    ledger: Arc<Ledger>,
    owner: Owner,
    open: bool,
}

impl Charge {
    /// The allocation is back where it is reused and nobody reads it any more.
    pub fn release(mut self) {
        self.open = false;
        self.ledger.charged[self.owner as usize].fetch_sub(1, Ordering::Release);
    }

    /// The allocation could not be given back: its charge stays.
    pub fn fail(self) {}
}

impl Drop for Charge {
    fn drop(&mut self) {
        if self.open {
            self.ledger.failed.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// An allocation lent to its readers, each of which holds the `Lent` in an `Arc`: when the last one lets it go, it goes
/// `home` charged to `Transport`, and its `Samples` charge is released after it arrived there, so it never shows in
/// neither and is never reused while a reader still has it. When it cannot go home, its charge stays.
pub struct Lent<T> {
    item: Option<T>,
    charge: Option<Charge>,
    home: Sender<Back<T>>,
}

impl<T> Lent<T> {
    /// `item`, charged with `charge` (to `Samples`), for readers; back through `home`.
    pub fn new(item: T, charge: Charge, home: Sender<Back<T>>) -> Lent<T> {
        Lent { item: Some(item), charge: Some(charge), home }
    }

    pub fn get(&self) -> &T {
        self.item.as_ref().expect("a lent allocation is there until it goes home")
    }
}

impl<T> Drop for Lent<T> {
    fn drop(&mut self) {
        let (Some(item), Some(lent)) = (self.item.take(), self.charge.take()) else { return };
        match self.home.send(Back::new(item, &lent.ledger)) {
            Ok(()) => lent.release(),
            Err(std::sync::mpsc::SendError(back)) => {
                // nowhere to go: the allocation is not proven back with its owner, its readers' charge stays
                if let Some(c) = back.charge {
                    c.release();
                }
                lent.fail();
            }
        }
    }
}

/// An allocation back from its readers, charged to `Transport` until its owner takes it (`take`). Its charge is None
/// only when `Transport` was at its bound (counted there).
pub struct Back<T> {
    item: T,
    charge: Option<Charge>,
}

impl<T> Back<T> {
    /// `item` on its way home, charged to `Transport` in `ledger`.
    pub fn new(item: T, ledger: &Arc<Ledger>) -> Back<T> {
        Back { item, charge: ledger.charge(Owner::Transport) }
    }

    /// The allocation to its owner for its next production: the `Transport` charge is released.
    pub fn take(self) -> T {
        if let Some(c) = self.charge {
            c.release();
        }
        self.item
    }
}
