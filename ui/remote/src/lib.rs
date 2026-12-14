// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! oos-remote: the remote transports of oos-ui (ADR 0064): VXI-11 on the scope, HiSLIP on a computer (and on the
//! scope with its switch, ADR 0102), the web server, and their announcement by mDNS / DNS-SD and LXI (ADR 0024). A
//! transport only frames messages (ADR 0022). VXI-11 and
//! HiSLIP take a program message from their client, hand it to the one SCPI interpreter of oos-ui as a `Program`, and
//! send back what the interpreter answered. The web server reads HTTP requests, keeps their limits and sends the
//! answers; what a route answers from the screen (its state, files, pictures, MCP) it asks oos-ui through
//! `http::Site`. None of them names anything of oos-ui; the compiler keeps it that way.

pub mod announce;
pub mod hislip;
pub mod http;
pub mod room;
pub mod vxi11;

pub use room::{Fit, Framing, Ready, Room};

/// One program message of a client, as a transport hands it to the interpreter and keeps it while the interpreter is
/// not done with it (a `*OPC?` that waits for an operation). The interpreter of oos-ui (`scpi::Program`) is the one
/// that runs on the scope; the tests of this crate have their own.
pub trait Program {
    /// The message as it came, one or more commands.
    fn new(text: &str) -> Self;
    /// The length of the message as it came, which a transport counts against its limits.
    fn bytes(&self) -> usize;
    /// Whether the message has an answer to send, also an empty one (a query that answered nothing).
    fn has_reply(&self) -> bool;
    /// The room its answer holds in the reply budget (`Room`): the transport gives it one on its client's link when it
    /// takes the message, and takes it back with the answer. None: an answer made without the budget.
    fn room(&mut self) -> &mut Option<Room>;
    /// Whether it waits for the room of its answer (`Room::waiting`), not for an operation. Like one that waits for an
    /// operation, a transport drops it, with its room, when its client closes its side.
    fn waits_for_room(&mut self) -> bool {
        self.room().as_ref().is_some_and(Room::waiting)
    }
    /// The room of its finished answer, exactly the answer with its framing, which the transport keeps beside it until
    /// it is written.
    fn take_room(&mut self) -> Option<oos_system::replies::Reservation> {
        self.room().take().and_then(Room::into_reservation)
    }
}

/// A program of the tests: its commands are run at once by a closure, as the interpreter would run them without
/// waiting. The separators of the answers are those of oos-ui's interpreter: `;` between the answers of one line,
/// a newline between lines.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Line {
    commands: std::collections::VecDeque<(String, bool)>,
    out: Vec<u8>,
    separator: u8,
    bytes: usize,
    has_reply: bool,
    room: Option<Room>,
}

#[cfg(test)]
impl Program for Line {
    fn new(text: &str) -> Self {
        let mut commands = std::collections::VecDeque::new();
        for line in text.split(['\n', '\r']).filter(|line| !line.trim().is_empty()) {
            for (index, command) in line.split(';').map(str::trim).filter(|s| !s.is_empty()).enumerate() {
                commands.push_back((command.to_string(), index == 0));
            }
        }
        Line { commands, separator: b';', bytes: text.len(), ..Line::default() }
    }
    fn bytes(&self) -> usize {
        self.bytes
    }
    fn has_reply(&self) -> bool {
        self.has_reply
    }
    fn room(&mut self) -> &mut Option<Room> {
        &mut self.room
    }
}

#[cfg(test)]
impl Line {
    /// Runs it as the transports run a program with the reply budget: the whole answer at once, reserved at its
    /// length; one without room waits until `Room::ready`, a short answer kept, a long one dropped and its commands
    /// run again (the interpreter of oos-ui does this per command); one that gives up answers what it kept, or an empty
    /// line.
    pub(crate) fn run(&mut self, exec: &mut dyn FnMut(&str) -> Vec<u8>) -> Option<Vec<u8>> {
        if let Some(room) = &mut self.room {
            match room.ready() {
                Ready::Wait => return None,
                Ready::GiveUp => {
                    self.commands.clear();
                    self.has_reply = true;
                    return Some(room.kept().unwrap_or_default());
                }
                Ready::Go => {}
            }
            if let Some(kept) = room.kept() {
                return Some(kept);
            }
        }
        let (commands, separator, has_reply) = (self.commands.clone(), self.separator, self.has_reply);
        let out = self.immediate(exec);
        match self.room.as_mut().filter(|_| self.has_reply).map(|room| (room.fit(out.len(), out.len()), room)) {
            Some((Fit::Keep, room)) => {
                room.keep(out);
                None
            }
            Some((Fit::Again, _)) => {
                // the answer is not held outside the budget: its commands run again once the room is there
                (self.commands, self.separator, self.has_reply) = (commands, separator, has_reply);
                None
            }
            Some((Fit::TooLarge, _)) => Some(Vec::new()),
            _ => Some(out),
        }
    }

    /// Runs every command with `exec`; the answers of the queries, joined.
    pub(crate) fn immediate(&mut self, exec: &mut dyn FnMut(&str) -> Vec<u8>) -> Vec<u8> {
        while let Some((command, new_line)) = self.commands.pop_front() {
            if new_line && self.has_reply {
                self.separator = b'\n';
            }
            let reply = exec(&command);
            if !reply.is_empty() || command.split_whitespace().next().is_some_and(|header| header.ends_with('?')) {
                if self.has_reply {
                    self.out.push(self.separator);
                }
                self.out.extend_from_slice(&reply);
                self.separator = b';';
                self.has_reply = true;
            }
        }
        std::mem::take(&mut self.out)
    }
}

// the generator of the hostile-input tests (ADR 0047), one file for every crate
#[cfg(test)]
#[path = "../../../hal/src/hostile/gen.rs"]
mod hostile;
