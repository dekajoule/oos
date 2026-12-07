// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The memory the remote transports hold for replies, in one account for the process (ADR 0107): per link and in
//! all. Every remote transport keeps it: the web server, SCPI on TCP, VXI-11 and HiSLIP. It is apart from the
//! acquisition's memory (docs/memory.md): records, queues and the RSS guard do not count here, and a reply does not
//! count there.
//!
//! How a transport uses it:
//!
//! - One `Link` per client: an HTTP connection, an SCPI connection, a VXI-11 connection (the links it makes take
//!   clones), a HiSLIP session (`shared().link()` when it is accepted or created). Clones of a `Link` share its count
//!   (the two channels of a HiSLIP session).
//! - An answer the frame loop makes at once (an SCPI, VXI-11 or HiSLIP reply, a page): `Link::reserve` with its exact
//!   length (and its framing) once it exists, before it is queued; an interpreter's answer as each command answers
//!   (oos-remote's `Room`). Never `RESP_MAX` as a bound: two large replies held by slow clients would leave no room
//!   for any query, not even `*IDN?`.
//! - An answer built off the frame loop (a picture encoded on a sender thread): `Link::reserve` with a bound before it
//!   is handed on (the exact length when it is known, as for a BMP), and `Reservation::resize` to its length once
//!   built, which gives back the rest; one that came out larger asks for the rest the same way.
//! - The `Reservation` stays with the reply until its last byte is written, or the client is given up, or the service
//!   is switched off: dropping it gives the bytes back. A reply in an `Outbox` keeps it beside the outbox; a reply on a
//!   sender thread takes it there (`net::answer_in_background`). A part of it that moves on (the data a VXI-11
//!   device_read takes from its link) is split off with its room (`Reservation::split`), and rooms of one client that
//!   go out together are joined (`Reservation::absorb`), without asking the budget again.
//! - `Refused::TooLarge`: more than one link may hold at all. Waiting does not help; the transport answers with its
//!   error (HTTP 409, SCPI the error the interpreter gives a reply over `RESP_MAX`).
//! - `Refused::Busy`: it does not fit now, beside what this link or the others hold. A transport that can wait keeps the
//!   request and asks again on a later pass (delay: SCPI, VXI-11, HiSLIP); one that cannot answers busy (HTTP 503
//!   "busy, try again").

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

/// The most one link holds in replies at once: the longest answer of the interpreter (`net::RESP_MAX`, 64 MiB) with
/// room for its framing.
pub const LINK_MAX: usize = crate::net::RESP_MAX + (64 << 10);
/// The most all links hold at once: two of the longest replies, and 16 MiB beside them for every other client's
/// replies (pictures of 0.1 to 1.8 MB, pages, short answers), which therefore always fit while replies are reserved
/// at their length. About 144 MiB, below the room docs/memory.md leaves under its warning.
pub const TOTAL_MAX: usize = 2 * LINK_MAX + (16 << 20);

/// The limits of a `Budget`: in all, and per link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub total: usize,
    pub link: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { total: TOTAL_MAX, link: LINK_MAX }
    }
}

/// Why a reservation was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// More than one link may hold at all (`Limits::link`, or `Limits::total` when that is smaller): it never fits.
    TooLarge,
    /// It does not fit now beside what this link or the others hold; it may after they are sent.
    Busy,
}

/// One account of reply memory. The process has one (`shared`); a test makes its own with small limits.
#[derive(Debug)]
pub struct Budget {
    limits: Limits,
    /// the bytes reserved by every link; the count of each link changes only while this is locked
    used: Mutex<usize>,
}

/// The process's account, which every remote transport uses.
pub fn shared() -> &'static Arc<Budget> {
    static SHARED: OnceLock<Arc<Budget>> = OnceLock::new();
    SHARED.get_or_init(|| Budget::new(Limits::default()))
}

impl Budget {
    pub fn new(limits: Limits) -> Arc<Budget> {
        Arc::new(Budget { limits, used: Mutex::new(0) })
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// What all links hold now.
    pub fn used(&self) -> usize {
        *self.lock()
    }

    /// A new client of this account, holding nothing.
    pub fn link(self: &Arc<Self>) -> Link {
        Link { budget: self.clone(), used: Arc::new(AtomicUsize::new(0)) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, usize> {
        self.used.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `more` bytes more for the link counted in `link`, when both limits keep them.
    fn take(&self, link: &AtomicUsize, more: usize) -> Result<(), Refused> {
        if more > self.limits.link.min(self.limits.total) {
            return Err(Refused::TooLarge);
        }
        let mut used = self.lock();
        let mine = link.load(Relaxed);
        if mine.saturating_add(more) > self.limits.link || used.saturating_add(more) > self.limits.total {
            return Err(Refused::Busy);
        }
        *used += more;
        link.store(mine + more, Relaxed);
        Ok(())
    }

    /// `less` bytes back from the link counted in `link`.
    fn give(&self, link: &AtomicUsize, less: usize) {
        let mut used = self.lock();
        *used = used.saturating_sub(less);
        link.store(link.load(Relaxed).saturating_sub(less), Relaxed);
    }
}

/// One client of a `Budget`: what its replies hold counts against `Limits::link` and, with every other link's,
/// against `Limits::total`.
#[derive(Clone, Debug)]
pub struct Link {
    budget: Arc<Budget>,
    used: Arc<AtomicUsize>,
}

impl Link {
    /// Room for a reply of `bytes`, before it is built; held until the `Reservation` is dropped.
    pub fn reserve(&self, bytes: usize) -> Result<Reservation, Refused> {
        self.budget.take(&self.used, bytes)?;
        Ok(Reservation { budget: self.budget.clone(), link: self.used.clone(), bytes })
    }

    /// What this link holds now.
    pub fn used(&self) -> usize {
        let _counted = self.budget.lock();
        self.used.load(Relaxed)
    }
}

/// The room of one reply. Dropping it gives the room back: when the reply is out, the client is given up, or the
/// service is switched off.
#[derive(Debug)]
pub struct Reservation {
    budget: Arc<Budget>,
    link: Arc<AtomicUsize>,
    bytes: usize,
}

impl Reservation {
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The room set to `bytes`, once the reply is built: less gives the rest back at once; more is asked for as
    /// `Link::reserve` asks, and on a refusal the room stays as it was.
    pub fn resize(&mut self, bytes: usize) -> Result<(), Refused> {
        if bytes > self.bytes {
            let more = bytes - self.bytes;
            if bytes > self.budget.limits.link.min(self.budget.limits.total) {
                return Err(Refused::TooLarge);
            }
            self.budget.take(&self.link, more)?;
        } else {
            self.budget.give(&self.link, self.bytes - bytes);
        }
        self.bytes = bytes;
        Ok(())
    }
}

impl Reservation {
    /// `bytes` of this room (at most what it has) as a room of their own, of the same link: a part of a reply that
    /// moves on (a VXI-11 device_read takes the start of what its link holds). Nothing is asked of the budget.
    pub fn split(&mut self, bytes: usize) -> Reservation {
        let bytes = bytes.min(self.bytes);
        self.bytes -= bytes;
        Reservation { budget: self.budget.clone(), link: self.link.clone(), bytes }
    }

    /// The room of `other`, a reservation of the same link (or of one of its clones), joined to this one: two parts of
    /// what one client holds, counted once. Nothing is asked of the budget.
    pub fn absorb(&mut self, mut other: Reservation) {
        assert!(Arc::ptr_eq(&self.link, &other.link), "a reservation joins only one of its own link");
        self.bytes += std::mem::take(&mut other.bytes);
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.give(&self.link, self.bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: Limits = Limits { total: 1000, link: 600 };

    /// Break it catches: a link that takes the whole account, a reply over the per-link limit answered "busy" (the
    /// client would ask again for ever), a small reply of another link refused while a large one is refused.
    #[test]
    fn a_reply_over_the_budget_is_refused_and_another_links_small_one_fits() {
        let budget = Budget::new(SMALL);
        let (a, b, c) = (budget.link(), budget.link(), budget.link());
        assert_eq!(a.reserve(601).unwrap_err(), Refused::TooLarge, "over the per-link limit: never fits");
        let held = a.reserve(500).unwrap();
        assert_eq!(a.reserve(200).unwrap_err(), Refused::Busy, "the link's own limit");
        let b_held = b.reserve(400).unwrap();
        assert_eq!(c.reserve(200).unwrap_err(), Refused::Busy, "the limit in all");
        let small = c.reserve(100).unwrap();
        assert_eq!((budget.used(), a.used(), b.used(), c.used()), (1000, 500, 400, 100));
        drop((held, b_held, small));
        assert_eq!((budget.used(), a.used(), b.used(), c.used()), (0, 0, 0, 0));
        assert!(c.reserve(600).is_ok(), "the room is back once the replies are gone");
    }

    /// A reservation made for a bound gives back what the reply did not take, and asks for more the same way as a
    /// new one; a refused growth leaves it as it was.
    #[test]
    fn a_reservation_follows_the_reply_it_was_made_for() {
        let budget = Budget::new(SMALL);
        let (a, b) = (budget.link(), budget.link());
        let mut r = a.reserve(600).unwrap();
        r.resize(150).unwrap();
        assert_eq!((r.bytes(), a.used(), budget.used()), (150, 150, 150));
        let other = b.reserve(600).unwrap();
        assert_eq!(r.resize(500).unwrap_err(), Refused::Busy, "beside the other link's 600 only 400 are left");
        assert_eq!(r.resize(700).unwrap_err(), Refused::TooLarge);
        assert_eq!((r.bytes(), budget.used()), (150, 750), "a refused growth changes nothing");
        r.resize(400).unwrap();
        assert_eq!(budget.used(), 1000);
        drop(other);
        drop(r);
        assert_eq!((budget.used(), a.used()), (0, 0));
    }

    /// Clones of a link share its count: two channels of one session cannot each hold the per-link limit.
    #[test]
    fn clones_of_a_link_share_its_limit() {
        let budget = Budget::new(SMALL);
        let a = budget.link();
        let again = a.clone();
        let _r = a.reserve(400).unwrap();
        assert_eq!(again.reserve(400).unwrap_err(), Refused::Busy);
        assert_eq!(again.used(), 400);
    }

    /// A part split off and joined again moves room between two holders of one link without asking the budget: a
    /// link at its limit can still hand on part of what it holds, and nothing is counted twice or lost.
    #[test]
    fn a_room_splits_and_joins_without_asking_the_budget() {
        let budget = Budget::new(SMALL);
        let a = budget.link();
        let mut whole = a.reserve(600).unwrap();
        let mut part = whole.split(250);
        assert_eq!((whole.bytes(), part.bytes(), a.used(), budget.used()), (350, 250, 600, 600));
        assert_eq!(whole.split(1000).bytes(), 350, "at most what it has; the part dropped gives it back");
        assert_eq!((whole.bytes(), a.used()), (0, 250));
        part.absorb(a.clone().reserve(100).unwrap());
        assert_eq!((part.bytes(), a.used(), budget.used()), (350, 350, 350));
        drop((whole, part));
        assert_eq!((a.used(), budget.used()), (0, 0));
    }

    /// Reservations from many threads at once never take the account over its limit, and all of it comes back.
    #[test]
    fn the_account_holds_across_threads() {
        let budget = Budget::new(Limits { total: 10_000, link: 10_000 });
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let link = budget.link();
                let budget = budget.clone();
                std::thread::spawn(move || {
                    for _ in 0..2000 {
                        if let Ok(r) = link.reserve(3000) {
                            assert!(budget.used() <= 10_000);
                            drop(r);
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(budget.used(), 0);
    }

    /// Break it catches: replies reserved at a bound of `RESP_MAX` each; two large replies held by slow clients then
    /// left no room for a short answer on any other link.
    #[test]
    fn two_held_large_replies_leave_room_for_a_short_answer_on_another_link() {
        let budget = Budget::new(Limits::default());
        let (a, b, scpi) = (budget.link(), budget.link(), budget.link());
        let _held = (a.reserve(LINK_MAX).unwrap(), b.reserve(LINK_MAX).unwrap());
        let idn = scpi.reserve(b"OOS,DHO924S,0,0.2.4\n".len()).expect("a short answer fits beside two long ones");
        assert_eq!(budget.used(), 2 * LINK_MAX + idn.bytes());
        // many short answers of other clients at once still fit
        let pages: Vec<_> = (0..64).map(|_| budget.link().reserve(48 << 10).unwrap()).collect();
        assert_eq!(pages.len(), 64);
    }

    #[test]
    fn the_process_account_has_the_documented_limits() {
        assert_eq!(shared().limits(), Limits { total: TOTAL_MAX, link: LINK_MAX });
        const { assert!(TOTAL_MAX >= 2 * LINK_MAX, "two of the longest replies fit at once") };
    }
}
