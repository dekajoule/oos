// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Who uses each scan-out buffer of an output (draw-pipeline plan, step 3b, presentation owner; ADR 0088 decision 2,
//! ADR 0098: no early reuse). A buffer is charged before the CPU copies a picture into it or the GPU helper is sent a
//! frame for it, and it stays charged while it is filled, while its flip is asked for and while it is on the screen.
//! It is released only when the device is proven done with it: the flip to the buffer after it completed (its event,
//! or a mode set that returned), a picture made in it was never shown, or the helper that was filling it has been
//! reaped. A collect that failed releases nothing. When no buffer is free the output takes no new picture: the screen
//! holds the one it shows, and the step is counted (`held`).
//!
//! The output declares its buffers as the `Presentation` bound of the draw path's ledger when it finds the ledger
//! (`attach`, `ledger`), and every buffer in use holds one `Presentation` charge. These charges are on the display's
//! own storage: they never block the source's START (`drawpipe::ledger::Owner::blocks_start`), and a full output
//! refuses no admission. The ledger is the draw path's (`drawpipe::ledger::Presentation`), handed here through
//! `Charges`: the display is below the draw path and does not name it.
//!
//! Pure state, driven by drm.rs with the events of the display (flips asked for and completed, mode sets) and the
//! helper's lifetime (`HELPERS`, gpu.rs); the tests inject the same events.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// The `Presentation` owner of the draw path's ledger, as an output charges it.
pub trait Charges: Send + Sync {
    /// `n` more buffers may be charged at once: an output's buffers come with it.
    fn widen(&self, n: usize);
    /// `n` fewer: the output is gone, its charges released.
    fn narrow(&self, n: usize);
    /// One buffer charged; None (counted) at the bound.
    fn charge(&self) -> Option<Box<dyn Held>>;
    /// A charge refused without being tried (every buffer in use), counted as a refusal.
    fn refuse(&self);
}

/// One `Presentation` charge: given back by `release` only; dropped without it, it stays charged (a failed release).
pub trait Held: Send {
    fn release(self: Box<Self>);
}

/// Where an output finds the ledger: None until the draw path's pipe has started.
pub type Find = fn() -> Option<Arc<dyn Charges>>;

/// Set once by the draw path (`register`).
static FIND: OnceLock<Find> = OnceLock::new();

/// The draw path says where its ledger is (`drawpipe::set_enabled`).
pub fn register(find: Find) {
    let _ = FIND.set(find);
}

/// The draw path's ledger, once its pipe has started.
pub fn ledger() -> Option<Arc<dyn Charges>> {
    FIND.get().and_then(|find| find())
}

/// Who fills a charged buffer: the CPU (done when its copy returns) or the GPU helper with this number (done when its
/// frame is collected, gone when it is reaped; `HELPERS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filler {
    Cpu,
    Helper(u64),
}

/// The use of one buffer. `Queued` and `Shown` carry the order in which they were asked for, so a flip that completes
/// after a later picture was shown by a mode set does not put its older picture back as the one on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    /// nobody uses it: it may be charged
    Free,
    /// charged for a picture being made in it, not asked to be shown yet
    Fill(Filler),
    /// asked to be shown by a flip whose completion has not come yet
    Queued(u64),
    /// on the screen
    Shown(u64),
}

struct Slot {
    used: Use,
    /// its `Presentation` charge, while it is in use and the output is attached to a ledger
    charge: Option<Box<dyn Held>>,
}

/// The scan-out buffers of one output.
pub struct Scanout {
    slots: Vec<Slot>,
    /// buffers whose flip completion is to come, oldest first (flips complete in the order they were asked for)
    queue: VecDeque<usize>,
    /// the order of the last flip or mode set asked for
    order: u64,
    ledger: Option<Arc<dyn Charges>>,
    /// steps whose picture was held because every buffer was in use
    pub held: u64,
    /// buffers released because the helper filling them was reaped before their picture was shown (a failed collect)
    pub abandoned: u64,
    /// the last charge found no buffer: the step's picture was held
    pub holding: bool,
}

impl Scanout {
    /// An output with `n` buffers, none in use, attached to no ledger.
    pub fn new(n: usize) -> Scanout {
        let slots = (0..n).map(|_| Slot { used: Use::Free, charge: None }).collect();
        Scanout { slots, queue: VecDeque::new(), order: 0, ledger: None, held: 0, abandoned: 0, holding: false }
    }

    /// The draw path's ledger: the output's buffers widen its `Presentation` bound, and each buffer in use takes its
    /// charge now. Once only; the output keeps it until `close`.
    pub fn attach(&mut self, ledger: Arc<dyn Charges>) {
        if self.ledger.is_some() {
            return;
        }
        ledger.widen(self.slots.len());
        for s in self.slots.iter_mut().filter(|s| s.used != Use::Free) {
            s.charge = ledger.charge();
        }
        self.ledger = Some(ledger);
    }

    pub fn attached(&self) -> bool {
        self.ledger.is_some()
    }

    /// The use of buffer `i` (Free for a buffer the output does not have).
    pub fn of(&self, i: usize) -> Use {
        self.slots.get(i).map_or(Use::Free, |s| s.used)
    }

    /// The buffer on the screen.
    pub fn shown(&self) -> Option<usize> {
        self.slots.iter().position(|s| matches!(s.used, Use::Shown(_)))
    }

    /// The buffers in use.
    #[cfg(test)]
    pub fn busy(&self) -> usize {
        self.slots.iter().filter(|s| s.used != Use::Free).count()
    }

    /// A free buffer charged for `filler`'s picture, the one after the shown buffer first; None when every buffer is
    /// in use (the step's picture is held, counted, and refused at the output's owner in the ledger).
    pub fn charge(&mut self, filler: Filler) -> Option<usize> {
        let i = self.charge_free(filler);
        self.holding = i.is_none();
        i
    }

    fn charge_free(&mut self, filler: Filler) -> Option<usize> {
        let n = self.slots.len();
        let from = self.shown().map_or(0, |s| s + 1);
        let free = (0..n).map(|k| (from + k) % n).find(|&i| self.slots[i].used == Use::Free);
        let Some(i) = free else {
            self.held += 1;
            if let Some(l) = &self.ledger {
                l.refuse();
            }
            return None;
        };
        let charge = match &self.ledger {
            Some(l) => Some(l.charge()?),
            None => None,
        };
        self.slots[i] = Slot { used: Use::Fill(filler), charge };
        Some(i)
    }

    /// Whether buffer `i` holds a picture made for it that may be shown (charged, not asked to be shown yet).
    pub fn filled(&self, i: usize) -> bool {
        matches!(self.of(i), Use::Fill(_))
    }

    /// A flip to filled buffer `i` was asked for; its completion is to come (`flipped`, `settled`). False, and
    /// nothing changes, for a buffer that is not filled.
    pub fn queue(&mut self, i: usize) -> bool {
        if !self.filled(i) {
            return false;
        }
        self.order += 1;
        self.slots[i].used = Use::Queued(self.order);
        self.queue.push_back(i);
        true
    }

    /// Filled buffer `i` is on the screen now (a mode set returned): the buffer shown before it is released. Flips
    /// still to complete keep their buffers until they do. False, and nothing changes, for a buffer that is not filled.
    pub fn show(&mut self, i: usize) -> bool {
        if !self.filled(i) {
            return false;
        }
        self.order += 1;
        if let Some(old) = self.shown() {
            self.release(old);
        }
        self.slots[i].used = Use::Shown(self.order);
        true
    }

    /// The oldest flip asked for completed: its buffer is on the screen and the one shown before it is released, unless
    /// a later picture was shown in the meantime by a mode set; then its own buffer is released. Nothing without a
    /// flip asked for.
    pub fn flipped(&mut self) {
        let Some(q) = self.queue.pop_front() else { return };
        let Use::Queued(o) = self.slots[q].used else { return };
        match self.shown() {
            Some(s) if matches!(self.slots[s].used, Use::Shown(so) if so > o) => self.release(q),
            shown => {
                if let Some(s) = shown {
                    self.release(s);
                }
                self.slots[q].used = Use::Shown(o);
            }
        }
    }

    /// Every flip asked for has completed (an output without flip events: the kernel accepted a later flip or mode
    /// set, which it does only once the flip before has completed).
    pub fn settled(&mut self) {
        while !self.queue.is_empty() {
            self.flipped();
        }
    }

    /// Filled buffer `i` will not be shown (its flip and mode set were refused): nobody uses it any more.
    pub fn unshown(&mut self, i: usize) {
        if self.filled(i) {
            self.release(i);
        }
    }

    /// `reaped` helpers have been reaped (`HELPERS`): the buffers they were filling and never got to show are released.
    pub fn reaped(&mut self, reaped: u64) {
        for i in 0..self.slots.len() {
            if matches!(self.slots[i].used, Use::Fill(Filler::Helper(n)) if n <= reaped) {
                self.abandoned += 1;
                self.release(i);
            }
        }
    }

    /// A helper not reaped yet (numbered above `reaped`) was sent a frame for a buffer and its picture is not
    /// collected: it may still write the buffer, which is therefore neither freed nor given back.
    pub fn helper_filling(&self, reaped: u64) -> bool {
        self.slots.iter().any(|s| matches!(s.used, Use::Fill(Filler::Helper(n)) if n > reaped))
    }

    /// The output is turned off and its buffers freed: every charge goes back, and its bound leaves the ledger.
    pub fn close(&mut self) {
        for i in 0..self.slots.len() {
            self.release(i);
        }
        self.queue.clear();
        if let Some(l) = self.ledger.take() {
            l.narrow(self.slots.len());
        }
    }

    fn release(&mut self, i: usize) {
        let s = &mut self.slots[i];
        s.used = Use::Free;
        if let Some(c) = s.charge.take() {
            c.release();
        }
    }
}

/// The GPU helpers of this process (gpu.rs), started and reaped one at a time: a buffer charged for helper `n` and not
/// shown is released once `n` helpers have been reaped (`Scanout::reaped`). A reaped helper's GPU work is assumed done
/// with the buffers it imported (not verified on hardware).
pub struct Helpers {
    started: AtomicU64,
    reaped: AtomicU64,
}

pub static HELPERS: Helpers = Helpers { started: AtomicU64::new(0), reaped: AtomicU64::new(0) };

impl Helpers {
    /// A helper starts: its number.
    pub fn start(&self) -> u64 {
        self.started.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// The last helper started has been reaped.
    pub fn reap(&self) {
        self.reaped.fetch_add(1, Ordering::AcqRel);
    }

    /// The number of the last helper started (the one running, if any).
    pub fn started(&self) -> u64 {
        self.started.load(Ordering::Acquire)
    }

    pub fn reaped(&self) -> u64 {
        self.reaped.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawpipe::ledger::{Ledger, Owner, Presentation};

    fn presentation(ledger: &Arc<Ledger>) -> Arc<dyn Charges> {
        Arc::new(Presentation(ledger.clone()))
    }

    /// A ledger with room for two batches of the source, and an output of three buffers attached to it.
    fn output() -> (Arc<Ledger>, Scanout) {
        let ledger = Ledger::new();
        ledger.declare(Owner::Samples, 2);
        ledger.declare(Owner::Retained, 2);
        let mut out = Scanout::new(3);
        out.attach(presentation(&ledger));
        (ledger, out)
    }

    // Break it catches (draw-pipeline plan, step 3b, `scanout_retires_after_flip`): a buffer reused while it is still
    // on the screen, waiting for its flip or being filled by the helper (`free` picking the buffer after the front
    // without asking who uses it), a picture taken while every buffer is busy, an output that holds the source back,
    // a charge given back by a collect that failed, or one never given back once its helper is gone.
    #[test]
    fn scanout_retires_after_flip() {
        let (ledger, mut out) = output();
        assert_eq!(ledger.bound(Owner::Presentation), 3, "the output declares the buffers it has");
        // the mode set shows the first picture
        let first = out.charge(Filler::Cpu).expect("a free buffer");
        assert!(out.show(first));
        // the helper is sent a frame (its result held: not collected yet)
        let a = out.charge(Filler::Helper(1)).expect("a free buffer");
        assert_ne!(a, first);
        // collected: its flip is asked for, the completion delayed; the next frame goes to the helper, held too
        assert!(out.queue(a));
        let b = out.charge(Filler::Helper(1)).expect("the third buffer");
        assert!(b != first && b != a);
        // every buffer is in use: the shown one until a's flip completes, a until its flip, b while the helper fills
        assert_eq!(out.busy(), 3);
        assert_eq!(ledger.charged(Owner::Presentation), 3);
        for _ in 0..4 {
            assert_eq!(out.charge(Filler::Cpu), None, "no busy buffer is reused");
            assert_eq!(out.charge(Filler::Helper(1)), None);
        }
        assert_eq!(out.held, 8, "each step without a buffer holds its picture, counted");
        assert!(out.holding, "the step's picture was held");
        assert_eq!(ledger.refused(Owner::Presentation), 8, "counted at the output's owner");
        assert_eq!(out.shown(), Some(first), "the picture holds");
        assert_eq!((out.of(a), out.of(b)), (Use::Queued(2), Use::Fill(Filler::Helper(1))));
        // the source goes on within its own bounds: funded up to its owners' bounds, then refused for those, not for
        // the output; and the output's charges do not hold START
        let r1 = ledger.reserve(10).expect("intake goes on while the output is full");
        let r2 = ledger.reserve(10).expect("intake goes on while the output is full");
        assert!(ledger.reserve(10).is_none(), "within the source's own bound");
        assert_eq!((ledger.refused(Owner::Samples), ledger.refused(Owner::Presentation)), (1, 8));
        drop((r1, r2));
        assert_eq!(ledger.teardown(), Ok(()), "presentation charges do not block START");
        // b's collect fails: nothing is flipped, b stays charged; a's flip completes and retires the first picture
        out.flipped();
        assert_eq!(out.shown(), Some(a));
        assert_eq!(out.of(first), Use::Free, "retired by the flip after it");
        let next = out.charge(Filler::Cpu).expect("the retired buffer");
        assert_eq!(next, first, "never the buffer whose collect failed");
        assert!(!out.holding, "a picture taken again");
        assert_eq!(out.of(b), Use::Fill(Filler::Helper(1)), "a failed collect stays charged");
        assert!(out.helper_filling(0), "its helper may still write it");
        out.reaped(0);
        assert_eq!(out.of(b), Use::Fill(Filler::Helper(1)), "while its helper lives");
        assert_eq!(ledger.charged(Owner::Presentation), 3);
        // the helper is reaped: the buffer it never got to show goes back
        out.reaped(1);
        assert_eq!((out.of(b), out.abandoned), (Use::Free, 1));
        assert!(!out.helper_filling(1));
        assert_eq!(ledger.charged(Owner::Presentation), 2);
        out.close();
        assert_eq!((ledger.charged(Owner::Presentation), ledger.bound(Owner::Presentation)), (0, 0));
        assert_eq!(ledger.failed(), 0, "every charge released, none dropped");
    }

    // Break it catches (review of #932): an output closed, its buffers unmapped and its charges given back, while the
    // helper may still write the frame it was sent for it (a monitor unplugged with its frame in work).
    #[test]
    fn a_buffer_in_helper_work_keeps_its_output() {
        let (_, mut out) = output();
        let first = out.charge(Filler::Cpu).unwrap();
        out.show(first);
        assert!(!out.helper_filling(0), "nothing sent to a helper");
        let sent = out.charge(Filler::Helper(2)).unwrap();
        assert!(out.helper_filling(1), "helper 2 lives: its frame may still be written");
        // collected and flipped: the helper is done with it
        out.queue(sent);
        assert!(!out.helper_filling(1));
        // a frame given up: done only once its helper is reaped
        let given_up = out.charge(Filler::Helper(2)).unwrap();
        assert!(out.helper_filling(1) && !out.helper_filling(2));
        assert_eq!(out.of(given_up), Use::Fill(Filler::Helper(2)));
    }

    // Break it catches: a late flip event that puts its older picture back on the screen after a mode set showed a
    // newer one, or releases the newer one; a flip's buffer released at the mode set before its event came.
    #[test]
    fn a_late_flip_keeps_its_buffer_until_its_event_after_a_mode_set() {
        let (ledger, mut out) = output();
        let first = out.charge(Filler::Cpu).unwrap();
        out.show(first);
        let late = out.charge(Filler::Cpu).unwrap();
        out.queue(late);
        // the flip's event is late: the next picture by a mode set
        let set = out.charge(Filler::Cpu).unwrap();
        assert!(out.show(set));
        assert_eq!((out.shown(), out.of(first)), (Some(set), Use::Free), "the mode set retires the picture before");
        assert!(matches!(out.of(late), Use::Queued(_)), "the late flip keeps its buffer until its event");
        out.flipped();
        assert_eq!((out.shown(), out.of(late)), (Some(set), Use::Free), "the late event retires only its own");
        assert_eq!(ledger.charged(Owner::Presentation), 1);
    }

    // Break it catches: an output without flip events (the monitor) whose flips never complete, or complete before
    // the kernel accepted a later one; a picture whose flip was refused kept charged for ever.
    #[test]
    fn a_monitor_flip_completes_when_a_later_one_is_accepted() {
        let (_, mut out) = output();
        let first = out.charge(Filler::Cpu).unwrap();
        out.show(first);
        let a = out.charge(Filler::Cpu).unwrap();
        out.queue(a);
        assert_eq!(out.shown(), Some(first), "not proven yet");
        let b = out.charge(Filler::Cpu).unwrap();
        // a flip still in the kernel: refused, its picture not shown
        out.unshown(b);
        assert_eq!(out.of(b), Use::Free);
        let b = out.charge(Filler::Cpu).unwrap();
        // accepted: the one before has completed
        out.settled();
        out.queue(b);
        assert_eq!((out.shown(), out.of(first)), (Some(a), Use::Free));
    }

    // Break it catches: a flip or mode set of a buffer nobody charged (a frame of a monitor unplugged in between, a
    // stale index), which would show a picture that is not there and release a buffer in use.
    #[test]
    fn a_buffer_not_filled_is_never_shown() {
        let (_, mut out) = output();
        let first = out.charge(Filler::Cpu).unwrap();
        out.show(first);
        assert!(!out.queue(1) && !out.show(2) && !out.queue(first) && !out.show(7));
        assert_eq!((out.shown(), out.busy()), (Some(first), 1));
        out.flipped();
        assert_eq!(out.shown(), Some(first), "no flip asked for: nothing completes");
    }

    // Break it catches: buffers in use before the ledger is found left uncharged, or charged twice; the CPU route
    // not turning through the buffers after the shown one.
    #[test]
    fn a_ledger_found_later_charges_the_buffers_in_use() {
        let mut out = Scanout::new(3);
        let first = out.charge(Filler::Cpu).unwrap();
        out.show(first);
        let q = out.charge(Filler::Cpu).unwrap();
        assert_eq!(q, first + 1, "the buffer after the shown one");
        out.queue(q);
        let ledger = Ledger::new();
        out.attach(presentation(&ledger));
        out.attach(presentation(&ledger));
        assert_eq!((ledger.bound(Owner::Presentation), ledger.charged(Owner::Presentation)), (3, 2));
        out.flipped();
        assert_eq!(ledger.charged(Owner::Presentation), 1);
        // a second output widens the bound, and closing it narrows it again
        let mut monitor = Scanout::new(3);
        monitor.attach(presentation(&ledger));
        assert_eq!(ledger.bound(Owner::Presentation), 6);
        monitor.close();
        out.close();
        assert_eq!((ledger.bound(Owner::Presentation), ledger.charged(Owner::Presentation)), (0, 0));
    }
}
