// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The room one program's answer holds in the reply budget (`oos_system::replies`, ADR 0107) while the interpreter
//! makes it: SCPI on TCP, VXI-11 and HiSLIP give each program of a client a `Room` on the client's `Link`, and take it
//! with the answer, to keep beside it until its last byte is written.
//!
//! The answer is reserved at its length as each command answers, with what the transport puts around it (`Framing`),
//! never at a bound before. An answer the budget has no room for now (`Refused::Busy`) waits, and the program with
//! it: the transport keeps the program and asks again on its next pass, which costs one reservation and runs
//! nothing; the programs that wait are served oldest first (`replies::Waiter`). A short answer (at most `KEEP_MAX`)
//! is kept while it waits, because a query such as `*ESR?` or `:SYSTem:ERRor?` must not be asked twice; a longer one
//! (a waveform, a picture) is dropped, and its command runs again once the room it took is there, so no long answer
//! is held outside the budget. One larger than a client may hold at all (`Refused::TooLarge`) never fits: the
//! interpreter drops the rest of the program with the error it gives an answer over `RESP_MAX`.
//!
//! A program keeps the room of its answers so far while it waits for more, so two programs can each hold part of the
//! budget and wait for the rest. Such a wait therefore ends: one that holds room and finds no more for `patience` (the
//! transport's `net::Limits::stall`, the time it gives a client that takes no reply) gives up (`Ready::GiveUp`), and
//! the interpreter answers what it has with -363, which gives the room back once it is written. One that holds no room
//! (a single long answer behind another client's slow reader) blocks nobody and waits until the room is there: what
//! holds it ahead of it is written, or given up by its own `Outbox` limits. A transport also drops a waiting program,
//! and its room, when its client closes its side.

use oos_system::replies::{Link, Refused, Reservation, Waiter};
use std::time::{Duration, Instant};

/// The longest answer of a command that is kept while it waits for its room (a query of state such as `*ESR?`, which
/// must not be asked twice); a longer one is made again. At most this much per waiting program is held outside the
/// budget: 64 KiB, the room `LINK_MAX` leaves beside `RESP_MAX` and its framing (`FRAMING_MAX`).
pub const KEEP_MAX: usize = 64 << 10;

/// What a transport puts around an answer: `end` bytes after it (the newline), and `head` bytes before each piece of
/// at most `piece` bytes of it with that end (HiSLIP's messages; 0 when it is not split).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Framing {
    pub end: usize,
    pub head: usize,
    pub piece: usize,
}

impl Framing {
    /// An answer and a newline (SCPI on TCP, VXI-11).
    pub const LINE: Framing = Framing { end: 1, head: 0, piece: 0 };

    /// The bytes an answer of `answer` bytes takes with this framing.
    pub fn of(&self, answer: usize) -> usize {
        let body = answer + self.end;
        let pieces = if self.piece == 0 { 1 } else { body.div_ceil(self.piece).max(1) };
        body + self.head * pieces
    }
}

/// What `Room::fit` says of a command's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// The room is there: the answer goes on.
    Taken,
    /// More than a client may hold at all: the rest of the program is dropped (-363).
    TooLarge,
    /// No room now, and the answer is short: the program keeps it (`Room::keep`) and waits.
    Keep,
    /// No room now, and the answer is long: it is dropped, its command runs again once `Room::ready`.
    Again,
}

/// What `Room::ready` says of a program that waited for room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    /// The room is there (or it did not wait): the program goes on.
    Go,
    /// Still no room: nothing runs.
    Wait,
    /// No room for longer than its patience: the rest of the program is dropped (-363), what it answered goes out.
    GiveUp,
}

/// An answer refused as busy, which `Room::ready` asks room for again.
#[derive(Debug)]
struct Wait {
    /// its length
    answer: usize,
    since: Instant,
    /// its place among the budget's waiters
    turn: Waiter,
}

/// The room of one program's answer on its client's `Link`.
#[derive(Debug)]
pub struct Room {
    link: Link,
    framing: Framing,
    /// how long an answer waits for its room before the program gives up
    patience: Duration,
    held: Option<Reservation>,
    wait: Option<Wait>,
    /// that answer's newest part, when it was short (`Fit::Keep`)
    kept: Option<Vec<u8>>,
}

impl Room {
    /// The room of a program on `link`, its answer framed with `framing`, which waits at most `patience` for room.
    pub fn new(link: Link, framing: Framing, patience: Duration) -> Room {
        Room { link, framing, patience, held: None, wait: None, kept: None }
    }

    pub fn framing(&self) -> Framing {
        self.framing
    }

    /// Room for an answer that is `answer` bytes long now, `reply` of them the newest command's: reserved at that
    /// length with the framing (the room grows, or shrinks to it).
    pub fn fit(&mut self, answer: usize, reply: usize) -> Fit {
        match self.reserve(answer, None) {
            Ok(()) => Fit::Taken,
            Err(Refused::TooLarge) => Fit::TooLarge,
            Err(Refused::Busy) => {
                let more = self.framing.of(answer).saturating_sub(self.held.as_ref().map_or(0, Reservation::bytes));
                self.wait = Some(Wait { answer, since: Instant::now(), turn: self.link.wait(more) });
                if reply <= KEEP_MAX {
                    Fit::Keep
                } else {
                    Fit::Again
                }
            }
        }
    }

    /// The room set to an answer of `answer` bytes; `turn`: in the turn of a waiter.
    fn reserve(&mut self, answer: usize, turn: Option<&Waiter>) -> Result<(), Refused> {
        let bytes = self.framing.of(answer);
        match (&mut self.held, turn) {
            (Some(r), Some(turn)) => r.resize_in_turn(bytes, turn),
            (Some(r), None) => r.resize(bytes),
            (None, turn) => {
                self.held = Some(match turn {
                    Some(turn) => self.link.reserve_in_turn(bytes, turn)?,
                    None => self.link.reserve(bytes)?,
                });
                Ok(())
            }
        }
    }

    /// The newest command's answer, refused as busy and short (`Fit::Keep`), kept until `ready`.
    pub fn keep(&mut self, reply: Vec<u8>) {
        self.kept = Some(reply);
    }

    /// Whether an answer refused as busy still waits for its room.
    pub fn waiting(&self) -> bool {
        self.wait.is_some()
    }

    /// Whether the program may go on: `Wait` while an answer refused as busy has no room yet, which is asked for here
    /// in its turn among the waiters, once a call (a pass of the transport): nothing is run for it. One that holds
    /// room for its answers so far and has waited longer than its patience gives up: its room for that answer is not
    /// asked for any more, the room of the answers before it stays with them, and the short answer kept for it is
    /// still there (`kept`), to go out with them outside the budget (at most `KEEP_MAX`). One that holds no room
    /// waits on: it keeps nobody else from room. One that has become too large for the budget's limits goes on, and
    /// `fit` refuses it again.
    pub fn ready(&mut self) -> Ready {
        let Some(wait) = self.wait.take() else { return Ready::Go };
        match self.reserve(wait.answer, Some(&wait.turn)) {
            Err(Refused::Busy) if self.holds() && wait.since.elapsed() >= self.patience => Ready::GiveUp,
            Err(Refused::Busy) => {
                self.wait = Some(wait);
                Ready::Wait
            }
            _ => Ready::Go,
        }
    }

    /// Whether it holds room in the budget for its answers so far: only then can it keep another program from room.
    fn holds(&self) -> bool {
        self.held.as_ref().is_some_and(|r| r.bytes() > 0)
    }

    /// The answer kept while it waited, once `ready` (also when it gave up): it goes on the program's answer now.
    pub fn kept(&mut self) -> Option<Vec<u8>> {
        self.kept.take()
    }

    /// The room of the finished answer, exactly its length with the framing; None when it has none (no answer, or a
    /// program run without the budget).
    pub fn into_reservation(self) -> Option<Reservation> {
        self.held
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oos_system::replies::{Budget, Limits};

    #[test]
    fn framing_counts_the_newline_and_every_message_head() {
        assert_eq!(Framing::LINE.of(0), 1);
        assert_eq!(Framing::LINE.of(100), 101);
        let hislip = Framing { end: 1, head: 16, piece: 4096 };
        assert_eq!(hislip.of(0), 17, "an empty answer is one message");
        assert_eq!(hislip.of(4095), 4096 + 16);
        assert_eq!(hislip.of(4096), 4097 + 32, "the newline starts a second message");
    }

    /// The room follows the answer as it grows; a short answer refused as busy is kept, a long one is to be made again;
    /// `ready` asks for the room once a call and lets the program go on once it is there; the room handed on is exact.
    #[test]
    fn an_answer_without_room_waits_and_goes_on_once_room_is_there() {
        let budget = Budget::new(Limits { total: 1000, link: 1000 });
        let (mine, other) = (budget.link(), budget.link());
        let mut room = Room::new(mine.clone(), Framing::LINE, Duration::MAX);
        assert_eq!(room.fit(10, 10), Fit::Taken);
        assert_eq!(mine.used(), 11);
        let held = other.reserve(980).unwrap();
        assert_eq!(room.fit(30, 20), Fit::Keep, "20 more bytes do not fit beside the other link's 980");
        room.keep(b"twenty bytes answer!".to_vec());
        assert!(room.waiting() && room.ready() == Ready::Wait, "still no room");
        assert_eq!(budget.used(), 991, "a refused growth changes nothing");
        drop(held);
        assert!(room.ready() == Ready::Go && !room.waiting());
        assert_eq!(room.kept().as_deref(), Some(&b"twenty bytes answer!"[..]));
        assert_eq!(mine.used(), 31);
        let held = other.reserve(950).unwrap();
        assert_eq!(room.fit(30 + KEEP_MAX + 1, KEEP_MAX + 1), Fit::TooLarge, "more than a link may hold at all");
        assert_eq!(room.fit(130, 100), Fit::Keep);
        drop(held);
        assert_eq!(room.ready(), Ready::Go);
        let big = Budget::new(Limits { total: 3 * KEEP_MAX, link: 3 * KEEP_MAX });
        let mut long = Room::new(big.link(), Framing::LINE, Duration::MAX);
        let _held = big.link().reserve(2 * KEEP_MAX).unwrap();
        assert_eq!(long.fit(KEEP_MAX + 1, KEEP_MAX + 1), Fit::Again, "a long answer is made again, not kept");
        assert!(long.kept().is_none());
        let r = room.into_reservation().unwrap();
        assert_eq!((r.bytes(), mine.used()), (131, 131));
        drop(r);
        assert_eq!(budget.used(), 0);
    }

    /// Break it catches: a program that waits for room for ever, holding the room of its answers so far (two such
    /// programs hold the budget and each wait for the other), or one that gives up holding nothing (a long answer
    /// behind a slow reader, which blocks nobody). Holding nothing, it waits whatever its patience; holding room, past
    /// its patience it gives up: the answer it waited for is asked for no more, the short one kept for it is handed on,
    /// the room of the answers before it stays with them until they are written; and it leaves the waiters, so it
    /// holds no younger one back.
    #[test]
    fn a_wait_past_its_patience_gives_up() {
        let budget = Budget::new(Limits { total: 100, link: 100 });
        let (mine, other) = (budget.link(), budget.link());
        let mut empty = Room::new(mine.clone(), Framing::LINE, Duration::ZERO);
        let all = other.reserve(100).unwrap();
        assert_eq!(empty.fit(40, 40), Fit::Keep);
        empty.keep(vec![b'x'; 40]);
        assert_eq!(empty.ready(), Ready::Wait, "it holds no room: it waits, whatever its patience");
        drop((all, empty));
        let mut room = Room::new(mine.clone(), Framing::LINE, Duration::ZERO);
        assert_eq!(room.fit(40, 40), Fit::Taken);
        let held = other.reserve(50).unwrap();
        assert_eq!(room.fit(80, 40), Fit::Keep);
        room.keep(vec![b'x'; 40]);
        assert_eq!(room.ready(), Ready::GiveUp);
        assert!(!room.waiting());
        assert_eq!(room.kept().map(|k| k.len()), Some(40), "the short answer it had goes out with the others");
        assert_eq!(room.ready(), Ready::Go, "nothing waits any more");
        let turn = other.wait(9);
        let young = other.reserve_in_turn(9, &turn).expect("41 and 50 of 100 held: the 9 fit, nobody older waits");
        assert!(other.reserve(1).is_err(), "the room of the answers so far stays");
        drop((held, young, turn));
        assert_eq!(room.into_reservation().map(|r| r.bytes()), Some(41));
        assert_eq!(budget.used(), 0);
    }
}
