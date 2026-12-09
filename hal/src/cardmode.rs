// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The boot card's SDR104 trial: when a start may try it, how the trial is judged, and the receipt that makes a failed
//! trial visible at the next start. High speed stays the installed default; SDR104 is only ever a fresh trial of one
//! start, never a latched mode. The receipt is durable first: a trial starts only after its receipt is on the card
//! (file and directory synced), so a power cut in the trial leaves a pending receipt and the next start knows. Pure
//! decisions (`decide_start`, `judge_trial`) and a few functions that write the receipt; nothing here is called by
//! the start yet, and the callers serialise (the update state's lock). Not yet verified on hardware.

use crate::bootcard::{Report, Timing};
use crate::fsutil::{remove_durable, write_atomic, DirSync, Opts};
use crate::update::hash::{hex, unhex};
use crate::update::{judge, Health, Verdict, START_TIMEOUT_S};
use std::io;
use std::path::Path;

/// Next to the update state (`update::STATE_PATH`).
pub const RECEIPT_PATH: &str = "/oos/update/cardmode";

/// What the owner chose for the boot card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    /// high speed, the installed default
    Hs,
    /// try SDR104 at a start
    Sdr104,
}

/// What a trial that did not end well does to the next start. The owner's rule is open, so the caller names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Miss {
    /// the next start tries again (the default: every start is a fresh trial)
    #[default]
    Fresh,
    /// the build stays at high speed until the receipt is cleared
    Latch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// the trial started and has no verdict
    Pending,
    /// the trial was judged bad
    Failed,
}

/// The durable record of one trial, in the line format of `update::State`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// the build that ran the trial
    pub build: String,
    pub sha256: [u8; 32],
    /// 1 for the first trial of a build, counting on while its receipt stays
    pub attempt: u32,
    pub phase: Phase,
    pub event: String,
}

impl Receipt {
    /// None unless build, sha256, attempt and phase are all there and well formed: a damaged receipt is not guessed at.
    pub fn parse(text: &str) -> Option<Receipt> {
        let (mut build, mut sha, mut attempt, mut phase, mut event) = (None, None, None, None, String::new());
        for l in text.lines() {
            let Some((k, v)) = l.split_once(' ') else { continue };
            let v = v.trim();
            match k {
                "build" if !v.is_empty() => build = Some(v.to_string()),
                "sha256" => sha = unhex(v).and_then(|b| <[u8; 32]>::try_from(b).ok()),
                "attempt" => attempt = v.parse().ok().filter(|&n| n > 0),
                "phase" => {
                    phase = Some(if v == "pending" {
                        Phase::Pending
                    } else if v == "failed" {
                        Phase::Failed
                    } else {
                        return None;
                    })
                }
                "event" => event = v.to_string(),
                _ => {}
            }
        }
        Some(Receipt { build: build?, sha256: sha?, attempt: attempt?, phase: phase?, event })
    }

    pub fn text(&self) -> String {
        let phase = if self.phase == Phase::Pending { "pending" } else { "failed" };
        let mut t = String::from("# OOS boot card trial receipt (oos_hal::cardmode, docs/boot.md)\n");
        t.push_str(&format!(
            "build {}\nsha256 {}\nattempt {}\nphase {}\n",
            self.build.replace('\n', " "),
            hex(&self.sha256),
            self.attempt,
            phase
        ));
        if !self.event.is_empty() {
            t.push_str(&format!("event {}\n", self.event.replace('\n', " ")));
        }
        t
    }

    /// Durable or an error: the receipt is replaced atomically and its directory synced.
    fn save_with(&self, path: &Path, write: &impl Fn(&Path, &[u8]) -> io::Result<()>) -> io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        write(path, self.text().as_bytes())
    }
}

fn write_durable(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic(path, bytes, &Opts { dir_sync: DirSync::Required, ..Default::default() })
}

/// What the receipt file holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    Absent,
    Valid(Receipt),
    /// unreadable or malformed
    Unusable,
}

pub fn load(path: &Path) -> Found {
    match std::fs::read_to_string(path) {
        Ok(t) => Receipt::parse(&t).map_or(Found::Unusable, Found::Valid),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Found::Absent,
        Err(_) => Found::Unusable,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    StayHs,
    /// try SDR104 (the receipt of this attempt is durable)
    Trial {
        attempt: u32,
    },
    /// no trial, and why (a message for the log)
    Refuse(String),
}

/// Whether this start tries SDR104. High speed unless the owner chose SDR104, no update trial is open (its verdict
/// must not mix with this one) and the receipt is usable; the device tree must offer SDR104 (`report.max`). With
/// `Miss::Latch` a receipt of the running build, pending or failed, keeps it at high speed; with `Miss::Fresh` it only
/// counts the attempt.
pub fn decide_start(
    setting: Setting,
    found: &Found,
    running_build: &str,
    update_trial_open: bool,
    report: &Report,
    miss: Miss,
) -> Start {
    if setting == Setting::Hs || update_trial_open || *found == Found::Unusable {
        return Start::StayHs;
    }
    if report.max != Some(Timing::Sdr104) {
        return Start::Refuse(format!(
            "the device tree offers {}, not SDR104",
            report.max.map_or("an unknown maximum", Timing::name)
        ));
    }
    match found {
        Found::Valid(r) if r.build == running_build => match miss {
            Miss::Latch => Start::StayHs,
            Miss::Fresh => Start::Trial { attempt: r.attempt.saturating_add(1) },
        },
        _ => Start::Trial { attempt: 1 },
    }
}

/// `decide_start` with the receipt read from `path`. A trial starts only when its receipt is durable: a write or a
/// directory sync that failed is `Refuse`, never a switch (a receipt that may be on the card stays, and reads as a
/// trial that did not finish).
pub fn begin(
    path: &Path,
    setting: Setting,
    build: &str,
    sha256: [u8; 32],
    update_trial_open: bool,
    report: &Report,
    miss: Miss,
) -> Start {
    begin_with(path, setting, Running { build, sha256 }, update_trial_open, report, miss, &write_durable)
}

/// The running build as the receipt names it: its id and the SHA-256 of its image.
#[derive(Clone, Copy)]
struct Running<'a> {
    build: &'a str,
    sha256: [u8; 32],
}

fn begin_with(
    path: &Path,
    setting: Setting,
    Running { build, sha256 }: Running<'_>,
    update_trial_open: bool,
    report: &Report,
    miss: Miss,
    write: &impl Fn(&Path, &[u8]) -> io::Result<()>,
) -> Start {
    match decide_start(setting, &load(path), build, update_trial_open, report, miss) {
        Start::Trial { attempt } => {
            let r = Receipt { build: build.to_string(), sha256, attempt, phase: Phase::Pending, event: String::new() };
            match r.save_with(path, write) {
                Ok(()) => Start::Trial { attempt },
                Err(e) => Start::Refuse(format!("the trial receipt is not durable ({e}): staying at high speed")),
            }
        }
        other => other,
    }
}

/// How the trial went. SDR104 counts only when the card negotiated it and the UI stayed stable (`update::judge`): a
/// card that fell back, or a timing still unknown at the timeout, is bad.
pub fn judge_trial(report: &Report, health: &Health) -> Verdict {
    match judge(health) {
        Verdict::Good => match report.timing {
            Some(Timing::Sdr104) => Verdict::Good,
            Some(t) => Verdict::Bad(format!("the card ran at {}, not SDR104", t.name())),
            None if health.elapsed >= START_TIMEOUT_S => {
                Verdict::Bad(format!("the card timing is not known ({})", report.source.name()))
            }
            None => Verdict::Wait,
        },
        v => v,
    }
}

/// The verdict into the receipt: good clears it (durably), bad marks it failed, no verdict yet leaves it.
pub fn finish(path: &Path, verdict: &Verdict) -> Result<(), String> {
    finish_with(path, verdict, &write_durable, &remove_durable)
}

fn finish_with(
    path: &Path,
    verdict: &Verdict,
    write: &impl Fn(&Path, &[u8]) -> io::Result<()>,
    remove: &impl Fn(&Path) -> io::Result<()>,
) -> Result<(), String> {
    let Found::Valid(mut r) = load(path) else { return Ok(()) };
    match verdict {
        Verdict::Wait => Ok(()),
        Verdict::Good => remove(path).map_err(|e| format!("clearing the trial receipt: {e}")),
        Verdict::Bad(why) => {
            r.phase = Phase::Failed;
            r.event = why.clone();
            r.save_with(path, write).map_err(|e| format!("writing the trial receipt: {e}"))
        }
    }
}

/// Early at a start that stays at high speed (the restart marker's pattern of `update::kexec_missed`): a pending
/// receipt means the previous trial did not end, the message says so once. `Miss::Fresh` removes the receipt, so the
/// next start is a fresh trial; `Miss::Latch` marks it failed and keeps it. A failed receipt is removed under
/// `Fresh`, kept under `Latch`; an unusable one is removed under `Fresh` too (a latch needs a person to look).
pub fn on_next_hs_start(path: &Path, miss: Miss) -> Result<Option<String>, String> {
    let found = load(path);
    let msg = match &found {
        Found::Valid(Receipt { phase: Phase::Pending, build, attempt, .. }) => {
            Some(format!("Card trial {attempt} of {} did not finish (the card or the start-up hung, or the power went off): at high speed", crate::update::short(build)))
        }
        _ => None,
    };
    match (miss, found) {
        (Miss::Latch, Found::Valid(mut r)) if r.phase == Phase::Pending => {
            r.phase = Phase::Failed;
            r.event = msg.clone().unwrap_or_default();
            r.save_with(path, &write_durable).map_err(|e| format!("writing the trial receipt: {e}"))?;
        }
        (Miss::Fresh, Found::Valid(_) | Found::Unusable) => {
            remove_durable(path).map_err(|e| format!("clearing the trial receipt: {e}"))?;
        }
        _ => {}
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootcard::Source;

    const SHA: [u8; 32] = [7; 32];
    const RUNNING: Running<'static> = Running { build: "b2", sha256: SHA };

    fn report(timing: Option<Timing>, max: Timing) -> Report {
        Report { timing, clock: Some(50_000_000), max: Some(max), source: Source::Ios }
    }

    fn receipt(build: &str, attempt: u32, phase: Phase) -> Found {
        Found::Valid(Receipt { build: build.into(), sha256: SHA, attempt, phase, event: String::new() })
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("oos-cardmode-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn start(found: &Found, setting: Setting, open: bool, max: Timing, miss: Miss) -> Start {
        decide_start(setting, found, "b2", open, &report(Some(Timing::Hs), max), miss)
    }

    // Break it catches: a receipt read back with a field lost or invented, a damaged one guessed at
    #[test]
    fn a_receipt_round_trips_and_a_damaged_one_is_no_receipt() {
        let r = Receipt {
            build: "b2 2026-12-09".into(),
            sha256: SHA,
            attempt: 3,
            phase: Phase::Failed,
            event: "fell back".into(),
        };
        assert_eq!(Receipt::parse(&r.text()), Some(r.clone()));
        let text = r.text();
        for key in ["build", "sha256", "attempt", "phase"] {
            let cut: String = text.lines().filter(|l| !l.starts_with(key)).map(|l| format!("{l}\n")).collect();
            assert_eq!(Receipt::parse(&cut), None, "without {key}");
        }
        assert_eq!(Receipt::parse(&text.replace("sha256 07", "sha256 0")), None);
        assert_eq!(Receipt::parse(&text.replace("attempt 3", "attempt 0")), None);
        assert_eq!(Receipt::parse(&text.replace("phase failed", "phase maybe")), None);
        assert_eq!(Receipt::parse(""), None);
    }

    // Break it catches: SDR104 tried without the owner's choice, during an update trial, on a malformed receipt or a
    // device tree that does not offer it; the latch ignored, or applied to another build's receipt
    #[test]
    fn a_start_tries_sdr104_only_when_everything_allows_it() {
        let go = |f: &Found| start(f, Setting::Sdr104, false, Timing::Sdr104, Miss::Fresh);
        assert_eq!(go(&Found::Absent), Start::Trial { attempt: 1 });
        assert_eq!(start(&Found::Absent, Setting::Hs, false, Timing::Sdr104, Miss::Fresh), Start::StayHs);
        assert_eq!(start(&Found::Absent, Setting::Sdr104, true, Timing::Sdr104, Miss::Fresh), Start::StayHs);
        assert_eq!(go(&Found::Unusable), Start::StayHs);
        assert!(matches!(start(&Found::Absent, Setting::Sdr104, false, Timing::Hs, Miss::Fresh), Start::Refuse(_)));
        let no_tree = Report { max: None, ..report(None, Timing::Hs) };
        assert!(matches!(
            decide_start(Setting::Sdr104, &Found::Absent, "b2", false, &no_tree, Miss::Fresh),
            Start::Refuse(_)
        ));
        // fresh: a receipt of this build only counts the attempt, whatever its phase; another build's starts over
        assert_eq!(go(&receipt("b2", 1, Phase::Pending)), Start::Trial { attempt: 2 });
        assert_eq!(go(&receipt("b2", 4, Phase::Failed)), Start::Trial { attempt: 5 });
        assert_eq!(go(&receipt("b1", 4, Phase::Failed)), Start::Trial { attempt: 1 });
        // latch: this build stays at high speed, a new build gets its own trial
        for phase in [Phase::Pending, Phase::Failed] {
            assert_eq!(
                start(&receipt("b2", 1, phase), Setting::Sdr104, false, Timing::Sdr104, Miss::Latch),
                Start::StayHs
            );
        }
        assert_eq!(
            start(&receipt("b1", 1, Phase::Failed), Setting::Sdr104, false, Timing::Sdr104, Miss::Latch),
            Start::Trial { attempt: 1 }
        );
        assert_eq!(Miss::default(), Miss::Fresh);
    }

    fn health(up: f64, restarts: u32, elapsed: f64) -> Health {
        Health { elapsed, ui_restarts: restarts, ui_up: up, startup_done: true }
    }

    // Break it catches: HS or a fallback counted as a good trial, a stable UI alone as proof, an unstable UI forgiven
    // for SDR104, a timing that never becomes known waited on for ever
    #[test]
    fn sdr104_counts_only_when_negotiated_and_the_ui_stayed_stable() {
        let stable = health(30.0, 0, 40.0);
        let sdr = report(Some(Timing::Sdr104), Timing::Sdr104);
        assert_eq!(judge_trial(&sdr, &stable), Verdict::Good);
        assert_eq!(judge_trial(&sdr, &health(30.0, 3, 40.0)), Verdict::Bad("oos-ui crashed 3 times".into()));
        assert_eq!(judge_trial(&sdr, &health(5.0, 0, 6.0)), Verdict::Wait);
        for t in [Timing::Hs, Timing::Sdr50, Timing::Ds] {
            let v = judge_trial(&report(Some(t), Timing::Sdr104), &stable);
            assert!(matches!(&v, Verdict::Bad(m) if m.contains(t.name())), "{v:?}");
        }
        let unknown = Report { timing: None, source: Source::Pending, ..sdr };
        assert_eq!(judge_trial(&unknown, &stable), Verdict::Wait);
        assert!(matches!(judge_trial(&unknown, &health(30.0, 0, START_TIMEOUT_S)), Verdict::Bad(_)));
    }

    // Break it catches: a switch without a durable receipt, a half-written receipt read as one, HS starts that write
    #[test]
    fn a_trial_starts_only_with_a_durable_receipt() {
        let d = dir("begin");
        let p = d.join("cardmode");
        let sdr = report(Some(Timing::Hs), Timing::Sdr104);
        let begin = |p: &Path, w: &dyn Fn(&Path, &[u8]) -> io::Result<()>| {
            begin_with(p, Setting::Sdr104, RUNNING, false, &sdr, Miss::Fresh, &w)
        };
        // the write fails (torn: nothing published), or publishes and fails the directory sync: no switch
        let eio = || io::Error::from_raw_os_error(libc::EIO);
        assert!(matches!(begin(&p, &|_, _| Err(eio())), Start::Refuse(_)));
        assert_eq!(load(&p), Found::Absent);
        let sync_fails = |p: &Path, b: &[u8]| -> io::Result<()> {
            std::fs::write(p, b)?;
            Err(io::Error::other(crate::fsutil::Published(eio())))
        };
        assert!(matches!(begin(&p, &sync_fails), Start::Refuse(_)));
        // what is on the card then reads as a trial that did not finish
        assert_eq!(load(&p), receipt("b2", 1, Phase::Pending));
        std::fs::remove_file(&p).unwrap();
        // a torn temporary file beside the receipt is not the receipt
        std::fs::write(d.join("cardmode.new"), "build b2\nsha256 0707").unwrap();
        assert_eq!(load(&p), Found::Absent);
        assert_eq!(begin(&p, &write_durable), Start::Trial { attempt: 1 });
        assert_eq!(load(&p), receipt("b2", 1, Phase::Pending));
        assert_eq!(begin(&p, &write_durable), Start::Trial { attempt: 2 });
        // a start that stays at high speed writes nothing
        std::fs::remove_file(&p).unwrap();
        let hs = begin_with(&p, Setting::Hs, RUNNING, false, &sdr, Miss::Fresh, &|_: &Path, _: &[u8]| panic!("write"));
        assert_eq!(hs, Start::StayHs);
        std::fs::write(&p, "build b2\n").unwrap();
        assert_eq!(begin(&p, &write_durable), Start::StayHs);
        let _ = std::fs::remove_dir_all(&d);
    }

    // Break it catches: a good trial that leaves its receipt (the next start reads a miss), a bad one that clears it,
    // a failed clear reported as done
    #[test]
    fn the_verdict_goes_into_the_receipt() {
        let d = dir("finish");
        let p = d.join("cardmode");
        let pending = || {
            std::fs::write(
                &p,
                Receipt { build: "b2".into(), sha256: SHA, attempt: 1, phase: Phase::Pending, event: String::new() }
                    .text(),
            )
            .unwrap()
        };
        pending();
        finish(&p, &Verdict::Wait).unwrap();
        assert_eq!(load(&p), receipt("b2", 1, Phase::Pending));
        let eio = |_: &Path| -> io::Result<()> { Err(io::Error::from_raw_os_error(libc::EIO)) };
        assert!(finish_with(&p, &Verdict::Good, &write_durable, &eio).is_err());
        finish(&p, &Verdict::Bad("fell back".into())).unwrap();
        let Found::Valid(r) = load(&p) else { panic!("receipt") };
        assert_eq!((r.phase, r.event.as_str()), (Phase::Failed, "fell back"));
        finish(&p, &Verdict::Good).unwrap();
        assert_eq!(load(&p), Found::Absent);
        finish(&p, &Verdict::Good).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    // Break it catches: a trial that did not end passing unnoticed, the message twice, a latch that lets go, a fresh
    // start blocked by a leftover
    #[test]
    fn a_pending_receipt_at_a_high_speed_start_is_a_failed_trial() {
        let d = dir("hs");
        let p = d.join("cardmode");
        let pending = || {
            std::fs::write(
                &p,
                Receipt { build: "b2".into(), sha256: SHA, attempt: 2, phase: Phase::Pending, event: String::new() }
                    .text(),
            )
            .unwrap()
        };
        assert_eq!(on_next_hs_start(&p, Miss::Fresh), Ok(None));
        pending();
        let msg = on_next_hs_start(&p, Miss::Fresh).unwrap().unwrap();
        assert!(msg.contains("Card trial 2 of b2 did not finish"), "{msg}");
        assert_eq!(load(&p), Found::Absent);
        assert_eq!(on_next_hs_start(&p, Miss::Fresh), Ok(None));
        pending();
        let msg = on_next_hs_start(&p, Miss::Latch).unwrap().unwrap();
        let Found::Valid(r) = load(&p) else { panic!("receipt") };
        assert_eq!((r.phase, r.event), (Phase::Failed, msg));
        assert_eq!(on_next_hs_start(&p, Miss::Latch), Ok(None));
        assert!(matches!(load(&p), Found::Valid(_)), "the latch stays");
        assert_eq!(on_next_hs_start(&p, Miss::Fresh), Ok(None));
        assert_eq!(load(&p), Found::Absent);
        std::fs::write(&p, "garbage\n").unwrap();
        assert_eq!(on_next_hs_start(&p, Miss::Latch), Ok(None));
        assert_eq!(load(&p), Found::Unusable);
        assert_eq!(on_next_hs_start(&p, Miss::Fresh), Ok(None));
        assert_eq!(load(&p), Found::Absent);
        let _ = std::fs::remove_dir_all(&d);
    }
}
