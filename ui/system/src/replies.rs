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
//!   "busy, try again"). One that waits says so (`Link::wait`) and asks again in its turn (`Link::reserve_in_turn`,
//!   `Reservation::resize_in_turn`): the waiters are served oldest first, whatever order the transports ask in.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

/// The most one link holds in replies at once: the longest answer of the interpreter (`net::RESP_MAX`, 64 MiB) with
/// room for its framing: `FRAMING_MAX`, and 64 KiB beside it.
pub const LINK_MAX: usize = crate::net::RESP_MAX + FRAMING_MAX + (64 << 10);
/// The most a transport puts around the longest answer: HiSLIP's header of 16 bytes on every message of at least
/// 4 KiB (the smallest message size it splits an answer into), 256 KiB for 64 MiB; a newline and a record mark are
/// less.
pub const FRAMING_MAX: usize = crate::net::RESP_MAX / (4 << 10) * 16;
/// The most all links hold at once: two of the longest replies, and 16 MiB beside them for every other client's
/// replies (pictures of 0.1 to 1.8 MB, pages, short answers), which therefore always fit while replies are reserved
/// at their length. About 145 MiB, below the room docs/memory.md leaves under its warning.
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
    /// the replies that wait for room (`Link::wait`); locked only after `used`, or alone
    waiters: Mutex<Waiters>,
}

/// The replies that wait for room, oldest first: by ticket, the count of the link each one waits on (the one a
/// `Link` and its clones share, kept alive here so that no other link takes its address while it waits) and the bytes
/// more it asks for.
#[derive(Debug, Default)]
struct Waiters {
    next: u64,
    need: BTreeMap<u64, (Arc<AtomicUsize>, usize)>,
}

/// The process's account, which every remote transport uses.
pub fn shared() -> &'static Arc<Budget> {
    static SHARED: OnceLock<Arc<Budget>> = OnceLock::new();
    SHARED.get_or_init(|| Budget::new(Limits::default()))
}

impl Budget {
    pub fn new(limits: Limits) -> Arc<Budget> {
        Arc::new(Budget { limits, used: Mutex::new(0), waiters: Mutex::default() })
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

    fn waiters(&self) -> std::sync::MutexGuard<'_, Waiters> {
        self.waiters.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `more` bytes more for the link counted in `link`, when both limits keep them; for a waiter (`turn`), also only
    /// when every waiter before it still finds the bytes it asks for beside them: the account with `more` taken, and
    /// the needs of all older waiters added up, stays within the limit in all, and the link's count with `more` taken,
    /// and the needs of the older waiters on the same link (a clone: the VXI-11 links of one connection, the two
    /// channels of a HiSLIP session) added up, within the per-link limit.
    fn take(&self, link: &AtomicUsize, more: usize, turn: Option<&Waiter>) -> Result<(), Refused> {
        if more > self.limits.link.min(self.limits.total) {
            return Err(Refused::TooLarge);
        }
        let mut used = self.lock();
        // both new counts are made, and checked, before either is changed: with limits near usize::MAX a sum that
        // overflows is refused, never wrapped
        let fits = |count: usize, limit: usize| count.checked_add(more).filter(|n| *n <= limit);
        let (Some(mine), Some(all)) = (fits(link.load(Relaxed), self.limits.link), fits(*used, self.limits.total))
        else {
            return Err(Refused::Busy);
        };
        if let Some(turn) = turn {
            // `all` and `mine` already hold `more`: what is left beside them must take every older waiter's need at
            // once, not only the oldest one's; on this link, the needs of the older waiters on it as well
            let older =
                self.waiters().need.range(..turn.ticket).try_fold((all, mine), |(all, mine), (_, (on, need))| {
                    let same = std::ptr::eq(Arc::as_ptr(on), link);
                    Some((all.checked_add(*need)?, if same { mine.checked_add(*need)? } else { mine }))
                });
            if older.is_none_or(|(all, mine)| all > self.limits.total || mine > self.limits.link) {
                return Err(Refused::Busy);
            }
        }
        *used = all;
        link.store(mine, Relaxed);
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
        self.reserve_with(bytes, None)
    }

    /// `reserve` for a reply that waits (`wait`): it gets the room only in its turn, once every older waiter's fits.
    pub fn reserve_in_turn(&self, bytes: usize, turn: &Waiter) -> Result<Reservation, Refused> {
        self.reserve_with(bytes, Some(turn))
    }

    fn reserve_with(&self, bytes: usize, turn: Option<&Waiter>) -> Result<Reservation, Refused> {
        self.budget.take(&self.used, bytes, turn)?;
        Ok(Reservation { budget: self.budget.clone(), link: self.used.clone(), bytes })
    }

    /// A reply of this link that waits for `bytes` more room (it was refused as `Refused::Busy`) joins the waiters of
    /// the budget, after every one already there; it leaves them when the `Waiter` is dropped.
    pub fn wait(&self, bytes: usize) -> Waiter {
        let mut w = self.budget.waiters();
        let ticket = w.next;
        w.next += 1;
        w.need.insert(ticket, (self.used.clone(), bytes));
        Waiter { budget: self.budget.clone(), ticket }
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
        self.resize_with(bytes, None)
    }

    /// `resize` for a reply that waits (`Link::wait`): more room only in its turn, as `Link::reserve_in_turn`.
    pub fn resize_in_turn(&mut self, bytes: usize, turn: &Waiter) -> Result<(), Refused> {
        self.resize_with(bytes, Some(turn))
    }

    fn resize_with(&mut self, bytes: usize, turn: Option<&Waiter>) -> Result<(), Refused> {
        if bytes > self.bytes {
            let more = bytes - self.bytes;
            if bytes > self.budget.limits.link.min(self.budget.limits.total) {
                return Err(Refused::TooLarge);
            }
            self.budget.take(&self.link, more, turn)?;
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

/// A reply that waits for room, in the order it came (`Link::wait`): while it waits, a younger waiter gets room only
/// when this one's, with those of all other older waiters, still fits beside it, in all and on its link. A reply that
/// is not waiting is not held back by it. Dropping it leaves the waiters.
#[derive(Debug)]
pub struct Waiter {
    budget: Arc<Budget>,
    ticket: u64,
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.budget.waiters().need.remove(&self.ticket);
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

    /// Break it catches: waiters served in the order the transports ask (a client's index), so a large reply that waits
    /// is overtaken again and again. A younger waiter gets room only when the oldest one's still fits; one that does
    /// not wait is not held back; a waiter that is dropped holds nobody back any more.
    #[test]
    fn waiters_are_served_oldest_first() {
        let budget = Budget::new(Limits { total: 1000, link: 1000 });
        let (old, young, other) = (budget.link(), budget.link(), budget.link());
        let full = other.reserve(900).unwrap();
        let (first, second) = (old.wait(300), young.wait(50));
        drop(full);
        assert_eq!(young.reserve_in_turn(800, &second).err(), Some(Refused::Busy), "the older one's 300 would not fit");
        let mut part = young.reserve_in_turn(700, &second).unwrap();
        assert_eq!(part.resize_in_turn(701, &second), Err(Refused::Busy));
        assert!(other.reserve(250).is_ok(), "a reply that does not wait is not held back");
        let mine = old.reserve_in_turn(300, &first).unwrap();
        drop(first);
        part.resize_in_turn(700, &second).unwrap();
        assert!(young.reserve_in_turn(0, &second).is_ok());
        drop((mine, part, second));
        let (a, b) = (old.wait(900), young.wait(10));
        drop(a);
        assert!(young.reserve_in_turn(1000, &b).is_ok(), "the waiter that left holds nobody back");
        assert_eq!(budget.used(), 0);
    }

    /// Break it catches: only the oldest waiter checked, so a younger one takes room the second-oldest needs. Every
    /// older waiter's need counts, added up, beside the reservation asked for.
    #[test]
    fn a_younger_waiter_leaves_room_for_all_older_ones() {
        let budget = Budget::new(Limits { total: 1000, link: 1000 });
        let (first, second, young) = (budget.link(), budget.link(), budget.link());
        let (one, two, three) = (first.wait(300), second.wait(400), young.wait(10));
        assert_eq!(young.reserve_in_turn(301, &three).err(), Some(Refused::Busy), "300 + 400 + 301 > 1000");
        assert_eq!(young.reserve_in_turn(400, &three).err(), Some(Refused::Busy), "fits beside the oldest alone");
        let held = young.reserve_in_turn(300, &three).unwrap();
        assert_eq!(second.reserve_in_turn(401, &two).err(), Some(Refused::Busy), "the oldest's 300 stays free");
        let mid = second.reserve_in_turn(400, &two).unwrap();
        drop(two);
        assert_eq!(first.reserve_in_turn(300, &one).map(|r| r.bytes()), Ok(300), "the oldest finds its room");
        drop((held, mid, one, three));
        assert_eq!(budget.used(), 0);
    }

    /// Break it catches: the needs of older waiters added only to the count in all, so a younger waiter on the same link
    /// (a clone: the VXI-11 links of one connection, the two channels of a HiSLIP session) takes the per-link room an
    /// older one needs. A waiter on another link is not held back by them.
    #[test]
    fn a_younger_waiter_leaves_its_link_room_for_the_older_ones_on_it() {
        let budget = Budget::new(Limits { total: 10_000, link: 1000 });
        let (a, other) = (budget.link(), budget.link());
        let channel = a.clone();
        let held = a.reserve(600).unwrap();
        let (old, young, apart) = (a.wait(300), channel.wait(400), other.wait(400));
        assert_eq!(
            channel.reserve_in_turn(400, &young).err(),
            Some(Refused::Busy),
            "600 + 300 + 400 > 1000 on the link"
        );
        assert_eq!(channel.reserve_in_turn(100, &young).map(|r| r.bytes()), Ok(100), "600 + 300 + 100 fit");
        let theirs = other.reserve_in_turn(400, &apart).expect("another link is not held back");
        let mine = a.reserve_in_turn(300, &old).expect("the older one finds its room on the link");
        drop((held, old));
        let late = channel.reserve_in_turn(400, &young).expect("nobody older waits on the link");
        assert_eq!((a.used(), other.used(), budget.used()), (700, 400, 1100));
        drop((mine, late, theirs, young, apart));
        assert_eq!((a.used(), other.used(), budget.used()), (0, 0, 0));
    }

    /// Break it catches: counts added with a check that saturates and then without one, so with limits near
    /// usize::MAX a reservation passes and the count wraps (or panics). A sum that would overflow is refused as busy,
    /// and neither count changes.
    #[test]
    fn a_reservation_whose_count_would_overflow_is_refused() {
        let budget = Budget::new(Limits { total: usize::MAX, link: usize::MAX });
        let (a, b) = (budget.link(), budget.link());
        let mut most = a.reserve(usize::MAX - 10).unwrap();
        assert_eq!(a.reserve(20).err(), Some(Refused::Busy), "the link's count would overflow");
        assert_eq!(b.reserve(20).err(), Some(Refused::Busy), "the count in all would overflow");
        assert_eq!(most.resize(usize::MAX - 5), Ok(()));
        assert_eq!(most.resize(usize::MAX), Ok(()), "up to the limit itself");
        let turn = b.wait(1);
        assert_eq!(b.reserve_in_turn(1, &turn).err(), Some(Refused::Busy));
        assert_eq!((a.used(), b.used(), budget.used()), (usize::MAX, 0, usize::MAX));
        drop((most, turn));
        assert_eq!(budget.used(), 0);
        assert!(b.reserve(20).is_ok());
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
