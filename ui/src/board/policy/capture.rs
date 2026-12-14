// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What the acquisition thread last knew of a STOP and of a completed SINGLE, apart from the screen's run state
//! (`:SYSTem:STATe?` `acq stop ...`, `single takeover ...`; docs/protocols/acquisition-start.md). `:TRIGger:STATus?`
//! answers the screen's STOP whatever the hardware confirmed.

use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

/// A STOP as the hardware confirmed it. A STOP held by the screen is one of the last three until the next RUN or
/// SINGLE the thread takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stop {
    /// no STOP held: running, or a RUN or SINGLE taken since
    #[default]
    Running,
    /// the stop pulse went out and the FSM's STOPPED status was seen (on the first poll or a retry)
    Observed,
    /// nothing was armed when the STOP came: no stop pulse, no STOPPED poll
    Unarmed,
    /// the stop pulse went out and STOPPED was not seen within the poll's bound: asked, not confirmed. It stays so
    /// when a reconfiguration ends the retries, as STOPPED was still never seen.
    Unconfirmed,
}

/// The screen taking the record of a completed SINGLE (its STOP, `Shared::hold`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Takeover {
    /// no SINGLE completed since the last RUN or SINGLE armed
    #[default]
    None,
    /// the record is queued and the screen has not held yet; nothing is armed
    Waiting,
    /// the screen held within the bound
    Taken,
    /// not taken within the bound (3 s); the record stays queued and nothing is armed until the next RUN or SINGLE
    Missed,
}

impl Stop {
    const ALL: [Stop; 4] = [Stop::Running, Stop::Observed, Stop::Unarmed, Stop::Unconfirmed];

    /// The word of `:SYSTem:STATe?`.
    pub fn word(self) -> &'static str {
        match self {
            Stop::Running => "running",
            Stop::Observed => "observed",
            Stop::Unarmed => "unarmed",
            Stop::Unconfirmed => "unconfirmed",
        }
    }
}

impl Takeover {
    const ALL: [Takeover; 4] = [Takeover::None, Takeover::Waiting, Takeover::Taken, Takeover::Missed];

    /// The word of `:SYSTem:STATe?`.
    pub fn word(self) -> &'static str {
        match self {
            Takeover::None => "none",
            Takeover::Waiting => "waiting",
            Takeover::Taken => "taken",
            Takeover::Missed => "missed",
        }
    }
}

/// The acquisition thread's latest, one thread writes them (as `compress::last_k`).
static STOP: AtomicU8 = AtomicU8::new(0);
static TAKEOVER: AtomicU8 = AtomicU8::new(0);

pub fn note_stop(s: Stop) {
    STOP.store(s as u8, Relaxed);
}

pub fn note_takeover(t: Takeover) {
    TAKEOVER.store(t as u8, Relaxed);
}

/// The STOP and the SINGLE takeover last noted.
pub fn last() -> (Stop, Takeover) {
    let stop = Stop::ALL.get(STOP.load(Relaxed) as usize).copied().unwrap_or_default();
    let takeover = Takeover::ALL.get(TAKEOVER.load(Relaxed) as usize).copied().unwrap_or_default();
    (stop, takeover)
}

/// The part of `:SYSTem:STATe?` for them.
pub fn line((stop, takeover): (Stop, Takeover)) -> String {
    format!(" acq stop {} single takeover {}", stop.word(), takeover.word())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: an unconfirmed STOP request shown with the word of an observed one, or a state that reads back
    // as another
    #[test]
    fn every_state_reads_back_and_has_its_own_word() {
        for (i, s) in Stop::ALL.into_iter().enumerate() {
            assert_eq!(s as usize, i);
            assert_eq!(Stop::ALL.iter().filter(|o| o.word() == s.word()).count(), 1);
        }
        for (i, t) in Takeover::ALL.into_iter().enumerate() {
            assert_eq!(t as usize, i);
            assert_eq!(Takeover::ALL.iter().filter(|o| o.word() == t.word()).count(), 1);
        }
        assert_ne!(Stop::Observed.word(), Stop::Unconfirmed.word());
        assert_eq!(line((Stop::Unconfirmed, Takeover::Missed)), " acq stop unconfirmed single takeover missed");
    }
}
