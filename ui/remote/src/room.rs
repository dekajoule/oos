// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The room one program's answer holds in the reply budget (`oos_system::replies`, ADR 0107) while the interpreter
//! makes it: SCPI on TCP, VXI-11 and HiSLIP give each program of a client a `Room` on the client's `Link`, and take it
//! with the answer, to keep beside it until its last byte is written.
//!
//! The answer is reserved at its length as each command answers, with what the transport puts around it (`Framing`),
//! never at a bound before. An answer the budget has no room for now (`Refused::Busy`) waits, and the program with
//! it: the transport keeps the program and asks again on its next pass, which costs one reservation and runs
//! nothing. A short answer (at most `KEEP_MAX`) is kept while it waits, because a query such as `*ESR?` or
//! `:SYSTem:ERRor?` must not be asked twice; a longer one (a waveform, a picture) is dropped, and its command runs
//! again once the room it took is there, so no long answer is held outside the budget. One larger than a client may
//! hold at all (`Refused::TooLarge`) never fits: the interpreter drops the rest of the program with the error it gives
//! an answer over `RESP_MAX`.

use oos_system::replies::{Link, Refused, Reservation};

/// The longest answer of a command that is kept while it waits for its room (a query of state such as `*ESR?`, which
/// must not be asked twice); a longer one is made again. At most this much per waiting program is held outside the
/// budget: 64 KiB, the room `LINK_MAX` leaves beside `RESP_MAX`.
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

/// The room of one program's answer on its client's `Link`.
#[derive(Debug)]
pub struct Room {
    link: Link,
    framing: Framing,
    held: Option<Reservation>,
    /// the length of the answer that was refused as busy, which `ready` asks for again
    wait: Option<usize>,
    /// that answer's newest part, when it was short (`Fit::Keep`)
    kept: Option<Vec<u8>>,
}

impl Room {
    pub fn new(link: Link, framing: Framing) -> Room {
        Room { link, framing, held: None, wait: None, kept: None }
    }

    pub fn framing(&self) -> Framing {
        self.framing
    }

    /// Room for an answer that is `answer` bytes long now, `reply` of them the newest command's: reserved at that
    /// length with the framing (the room grows, or shrinks to it).
    pub fn fit(&mut self, answer: usize, reply: usize) -> Fit {
        match self.reserve(answer) {
            Ok(()) => Fit::Taken,
            Err(Refused::TooLarge) => Fit::TooLarge,
            Err(Refused::Busy) => {
                self.wait = Some(answer);
                if reply <= KEEP_MAX {
                    Fit::Keep
                } else {
                    Fit::Again
                }
            }
        }
    }

    fn reserve(&mut self, answer: usize) -> Result<(), Refused> {
        let bytes = self.framing.of(answer);
        match &mut self.held {
            Some(r) => r.resize(bytes),
            None => {
                self.held = Some(self.link.reserve(bytes)?);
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

    /// Whether the program may go on: false while an answer refused as busy has no room yet, which is asked for here,
    /// once a call (a pass of the transport): nothing is run for it. One that has become too large for the budget's
    /// limits goes on, and `fit` refuses it again.
    pub fn ready(&mut self) -> bool {
        let Some(answer) = self.wait else { return true };
        match self.reserve(answer) {
            Err(Refused::Busy) => false,
            _ => {
                self.wait = None;
                true
            }
        }
    }

    /// The answer kept while it waited, once `ready`: it goes on the program's answer now.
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
        let mut room = Room::new(mine.clone(), Framing::LINE);
        assert_eq!(room.fit(10, 10), Fit::Taken);
        assert_eq!(mine.used(), 11);
        let held = other.reserve(980).unwrap();
        assert_eq!(room.fit(30, 20), Fit::Keep, "20 more bytes do not fit beside the other link's 980");
        room.keep(b"twenty bytes answer!".to_vec());
        assert!(room.waiting() && !room.ready(), "still no room");
        assert_eq!(budget.used(), 991, "a refused growth changes nothing");
        drop(held);
        assert!(room.ready() && !room.waiting());
        assert_eq!(room.kept().as_deref(), Some(&b"twenty bytes answer!"[..]));
        assert_eq!(mine.used(), 31);
        let held = other.reserve(950).unwrap();
        assert_eq!(room.fit(30 + KEEP_MAX + 1, KEEP_MAX + 1), Fit::TooLarge, "more than a link may hold at all");
        assert_eq!(room.fit(130, 100), Fit::Keep);
        drop(held);
        assert!(room.ready());
        let big = Budget::new(Limits { total: 3 * KEEP_MAX, link: 3 * KEEP_MAX });
        let mut long = Room::new(big.link(), Framing::LINE);
        let _held = big.link().reserve(2 * KEEP_MAX).unwrap();
        assert_eq!(long.fit(KEEP_MAX + 1, KEEP_MAX + 1), Fit::Again, "a long answer is made again, not kept");
        assert!(long.kept().is_none());
        let r = room.into_reservation().unwrap();
        assert_eq!((r.bytes(), mine.used()), (131, 131));
        drop(r);
        assert_eq!(budget.used(), 0);
    }
}
