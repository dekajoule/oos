// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The update state against the image in `recovery`, at an ordinary start (docs/update.md, "Recovery check at
//! start"). More than an update writes `recovery`: the install from the stock system (`gel-install`, which cannot
//! reach the state on /oos), a card in a reader, another system. Only the state is written here, never the card.

use super::card::{check_image, Region};
use super::hash::hex;
use super::{io, lock, short, Card, Entry, State, ROLLING_BACK, SLOT_WRITING};
use std::path::Path;

/// How `State::event` begins once a start found a rollback cut before it wrote `recovery` (`recovery`): still open,
/// like `ROLLING_BACK`, until the rollback is repeated or another update runs.
const ROLLBACK_CUT: &str = "rollback cut before it replaced build ";

/// What `recovery` holds, measured against the state; with the loader id of its header.
enum Found {
    /// The tracked build.
    Current([u8; 20]),
    /// The rollback image: a rollback cut between its write and its state save, or an installer that put it back.
    Previous([u8; 20]),
    /// Anything else, described.
    Other(String),
}

/// Early in rcS of an ordinary start, after the kexec reconciliation and before the start is counted. Nothing to do
/// while a kexec install or a staged candidate is pending (their reconciliation owns them), while a trial is open
/// (`boot_started` compares the running build with it; a cut rollback excepted) or when nothing is tracked. The
/// header alone decides when the state recorded its loader id for the tracked image; else the image is hashed once.
/// Some(message) when the state changed in a way worth a line in the log.
pub fn recovery(card: &mut Card, state_path: &Path) -> Result<Option<String>, String> {
    let _l = lock(state_path)?;
    let mut st = State::load(state_path).map_err(io("reading the update state"))?;
    let rolling_back = st.event.starts_with(ROLLING_BACK);
    if st.kexec.is_some() || st.staged.is_some() || (st.trial.is_some() && !rolling_back) {
        return Ok(None);
    }
    let Some(cur) = st.current.clone() else { return Ok(None) };
    card.check_layout()?;
    let msg = match identify(card, &st, &cur, rolling_back)? {
        Found::Current(id) if !rolling_back => {
            if st.recovery_id == Some((id, cur.sha256)) {
                return Ok(None);
            }
            st.recovery_id = Some((id, cur.sha256));
            None
        }
        Found::Current(id) => {
            // the rollback stopped before it wrote recovery: still to repeat (a trial still rolls back by itself)
            st.recovery_id = Some((id, cur.sha256));
            st.event = format!("{}{}: run it again", ROLLBACK_CUT, short(&cur.build));
            Some(st.event.clone())
        }
        Found::Previous(id) => {
            let prev = st.previous.clone().ok_or("no rollback image")?;
            st.event = format!("recovery holds the rollback image, build {}: tracked as installed", short(&prev.build));
            st.recovery_id = Some((id, prev.sha256));
            st.current = Some(prev);
            st.trial = None;
            Some(st.event.clone())
        }
        // a cut rollback keeps its entries: it can be repeated
        Found::Other(_) if rolling_back => return Ok(None),
        Found::Other(what) => {
            st.event = format!("recovery no longer holds build {} ({}): untracked", short(&cur.build), what);
            st.current = None;
            st.recovery_id = None;
            Some(st.event.clone())
        }
    };
    st.save(state_path).map_err(io("writing the update state"))?;
    Ok(msg)
}

fn identify(card: &mut Card, st: &State, cur: &Entry, rolling_back: bool) -> Result<Found, String> {
    let Some(h) = card.header(Region::Recovery).map_err(io("reading recovery"))? else {
        return Ok(Found::Other("no OOS image".into()));
    };
    // The id covers the kernel, the initramfs (with the build stamp in it) and the device tree: an installer that wrote
    // the tracked build again finds it tracked, also with other bytes outside the id (the rest of the header page,
    // padding). A power-on had the loader check the id against the image; a kexec start without an install word (the
    // SDR104 card trial, a start from RAM) did not, and then the header only says what recovery begins with (a body
    // damaged since is the loader's to refuse at the next power-on). A cut rollback is hashed all the same.
    if !rolling_back && h.len as u64 == cur.len && st.recovery_id == Some((h.id, cur.sha256)) {
        return Ok(Found::Current(h.id));
    }
    let (img, sha) = card.read_image(Region::Recovery, h.len).map_err(io("reading recovery"))?;
    if let Err(e) = check_image(&img) {
        return Ok(Found::Other(format!("a damaged image: {}", e)));
    }
    if sha == cur.sha256 {
        return Ok(Found::Current(h.id));
    }
    if st.previous.as_ref().is_some_and(|p| p.sha256 == sha) {
        return Ok(Found::Previous(h.id));
    }
    Ok(Found::Other(format!("image '{}', {} bytes, SHA-256 {}", h.name, h.len, &hex(&sha)[..16])))
}

/// `oos-update leave`: before another system takes over the card, drop what the state tracks (the installed build,
/// the rollback image, the claim on the rollback slot), so that neither the downgrade check nor a rollback nor an
/// install acts on it afterwards. Nothing on the card changes. Refused while an update is open. Returns the boot mode
/// (true: persist).
pub fn leave(state_path: &Path) -> Result<bool, String> {
    let _l = lock(state_path)?;
    let mut st = State::load(state_path).map_err(io("reading the update state"))?;
    if let Some(n) = st.trial {
        let b = st.current.as_ref().map_or("?", |c| short(&c.build));
        return Err(format!("build {} is on trial ({} starts): confirm it or roll it back first", b, n));
    }
    if st.kexec.is_some() || st.staged.is_some() {
        return Err("an install by kexec is under way: let it finish first (power-cycle)".into());
    }
    if st.event.starts_with(ROLLING_BACK) || st.event.starts_with(ROLLBACK_CUT) || st.event == SLOT_WRITING {
        return Err(format!("a cut write is open ({}): repeat it first", st.event));
    }
    st.current = None;
    st.previous = None;
    st.recovery_id = None;
    // what a cut staging left in the slot is no longer ours: the next install refuses data there without a header
    st.slot_owned = false;
    st.event = "tracking cleared by oos-update leave".into();
    st.save(state_path).map_err(io("writing the update state"))?;
    Ok(st.persist)
}
