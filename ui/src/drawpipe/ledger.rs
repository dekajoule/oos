// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The one reservation ledger of the draw path (ADR 0088 decisions 1 and 2, ADR 0098): every live allocation is
//! charged to exactly one owner, each owner has its own bound, a charge is taken before the allocation is produced or
//! lent, and it is released only after the last reader is done and the allocation is back where it is reused. A
//! release that fails keeps its charge, so the ledger can always say whether a stopped run is torn down (`teardown`).
//!
//! Wired: the read-out buffers of the batches, charged to `Samples` while the deposit workers read them and to
//! `Transport` while they wait, back from the readers, for the board's next read (`Home`, `Lent`, drawpipe.rs); the
//! records the board keeps beyond their batch, charged to `Retained` (`board::Kept`, through `Workers::retain`); the
//! drawers' sets of maps and the Average's runs the screen has not taken, charged to `Contribution` (`Mail`). The
//! presentation is declared with no bound: the picture handed to the screen is made outside the draw pipeline so far
//! (the frame loop and the GPU helper), so nothing in it can produce one yet (draw-pipeline-plan.md, step 3b).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// The owners of live allocations, each with its own lifetime and bound (ADR 0098).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// the source's storage between its readers and its next read: a read-out buffer back from the workers
    Transport,
    /// read-out samples lent, unchanged, to their readers (the deposit workers) until the last one is done
    Samples,
    /// records kept beyond their batch: the queue to the screen, the record of a STOP (`board::Kept`)
    Retained,
    /// a drawer's maps not merged into the picture yet, the Average's runs not taken (drawpipe.rs: `Mail`)
    Contribution,
    /// the picture handed to the screen: not wired yet
    Presentation,
}

impl Owner {
    pub const ALL: [Owner; 5] =
        [Owner::Transport, Owner::Samples, Owner::Retained, Owner::Contribution, Owner::Presentation];

    /// Whether a charge of this owner keeps a stopped run from being torn down: storage lent out of the source, which
    /// the next run's reads would reuse (ADR 0098: no early reuse). The source's own storage, the records kept and the
    /// maps drawn are copies their owner holds across a STOP until the screen takes or leaves them (stale ones by their
    /// stamp or view, as an obsolete view): the next run cannot overwrite them, and waiting for them would tie the
    /// source to the screen's pace (ADR 0098, Alternatives). They stay charged, within their bounds.
    pub fn blocks_start(self) -> bool {
        matches!(self, Owner::Samples)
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
    #[cfg(test)]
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

/// The board's view of a charge (`board::pipe::Held`): a retained record gives it back when it leaves.
impl crate::board::pipe::Held for Charge {
    fn release(self: Box<Self>) {
        Charge::release(*self)
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if self.open {
            self.ledger.failed.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Tests: a step injected into the hand-over (`Home::on_back`), given the ledger.
#[cfg(test)]
pub type Step = dyn Fn(&Ledger) + Send + Sync;

/// Where lent allocations come back to their owner, in the ledger they are charged in. Their hand-over from the
/// readers' charge to the owner's and the owner's `take` hold one lock, so the owner can never take an allocation that
/// is still charged to its readers, and never finds the readers' charge gone without the allocation there.
pub struct Home<T> {
    ledger: Arc<Ledger>,
    items: Mutex<VecDeque<(T, Charge)>>,
    /// tests: a step injected where a returned allocation has just become takeable (`back`)
    #[cfg(test)]
    pub on_back: std::sync::OnceLock<Box<Step>>,
}

impl<T> Home<T> {
    pub fn new(ledger: Arc<Ledger>) -> Arc<Home<T>> {
        Arc::new(Home {
            ledger,
            items: Mutex::default(),
            #[cfg(test)]
            on_back: Default::default(),
        })
    }

    pub fn ledger(&self) -> &Arc<Ledger> {
        &self.ledger
    }

    fn items(&self) -> std::sync::MutexGuard<'_, VecDeque<(T, Charge)>> {
        self.items.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `item` lent to readers, charged to `Samples` before any can read it; back with it when `Samples` is at its
    /// bound.
    pub fn lend(self: &Arc<Self>, item: T) -> Result<Lent<T>, T> {
        match self.ledger.charge(Owner::Samples) {
            Some(charge) => Ok(Lent { item: Some(item), charge: Some(charge), home: Arc::downgrade(self) }),
            None => Err(item),
        }
    }

    /// `item` (no reader has it) home for its owner, charged to `Transport`; false (it is dropped) when `Transport`
    /// is at its bound.
    pub fn put(&self, item: T) -> bool {
        let Some(charge) = self.ledger.charge(Owner::Transport) else { return false };
        self.items().push_back((item, charge));
        true
    }

    /// `item` back from its last reader, under the lock `take` holds: charged to `Transport` first, then its
    /// readers' charge released; when `Transport` is at its bound it keeps its readers' charge until it is taken.
    fn back(&self, item: T, lent: Charge) {
        let mut items = self.items();
        let charge = match self.ledger.charge(Owner::Transport) {
            Some(owner) => {
                lent.release();
                owner
            }
            None => lent,
        };
        items.push_back((item, charge));
        #[cfg(test)]
        if let Some(step) = self.on_back.get() {
            step(&self.ledger);
        }
    }

    /// The oldest allocation back, to its owner for the next production: its charge released.
    pub fn take(&self) -> Option<T> {
        let (item, charge) = self.items().pop_front()?;
        charge.release();
        Some(item)
    }
}

/// An allocation lent to its readers (`Home::lend`), each of which holds the `Lent` in an `Arc`: when the last one
/// lets it go it goes back to its owner (`Home::back`). When its `Home` is gone it cannot, and its readers' charge
/// stays.
pub struct Lent<T> {
    item: Option<T>,
    charge: Option<Charge>,
    home: Weak<Home<T>>,
}

impl<T> Lent<T> {
    pub fn get(&self) -> &T {
        self.item.as_ref().expect("a lent allocation is there until it goes back")
    }
}

impl<T> Drop for Lent<T> {
    fn drop(&mut self) {
        let (Some(item), Some(lent)) = (self.item.take(), self.charge.take()) else { return };
        match self.home.upgrade() {
            Some(home) => home.back(item, lent),
            // nowhere to go: the allocation is not proven back with its owner, its readers' charge stays
            None => lent.fail(),
        }
    }
}
