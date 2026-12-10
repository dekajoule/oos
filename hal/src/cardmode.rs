// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The boot card's SDR104 trial: when a start may try it, how the trial is judged, and the receipt that makes a failed
//! trial visible at the next start. High speed stays the installed default; SDR104 is only ever a fresh trial of one
//! start, never a latched mode. The receipt is durable first: a trial starts only after its receipt is on the card
//! (file and directory synced), so a power cut in the trial leaves a pending receipt and the next start knows. Pure
//! decisions (`decide_start`, `judge_trial`), the trial start's device tree (`trial_tree`) and a few functions that
//! write the receipt. `oos-update card` calls them early in rcS and `oos-update watch` judges the trial; the callers
//! serialise (the update state's lock). Not yet verified on hardware.

use crate::bootcard::{dt_max, Report, Timing};
use crate::fsutil::{remove_durable, write_atomic, DirSync, Opts};
use crate::update::fdt::{Fdt, Node};
use crate::update::hash::{hex, unhex};
use crate::update::{card, judge, Card, Health, State, Verdict, START_TIMEOUT_S};
use std::io;
use std::path::{Path, PathBuf};

/// Next to the update state (`update::STATE_PATH`).
pub const RECEIPT_PATH: &str = "/oos/update/cardmode";

/// The receipt next to the update state at `state_path` (`RECEIPT_PATH` for the unit's).
pub fn receipt_path(state_path: &Path) -> PathBuf {
    state_path.with_file_name("cardmode")
}

/// The owner's choice in `/oos/system.conf`: `boot.card_bus = sdr104` asks for the trial, anything else (no line) is
/// high speed.
pub const SETTING_KEY: &str = "boot.card_bus";
pub const SETTING_SDR104: &str = "sdr104";

/// The kernel command line word of a trial start (`trial_cmdline`).
pub const TRIAL_WORD: &str = "oos.card=sdr104";

/// The attempts of one build a `Miss::Fresh` trial gets while none succeeds: a card that hangs in SDR104 at every
/// start would otherwise never reach a start the owner can change the setting in.
pub const ATTEMPTS: u32 = 2;

/// What the owner chose for the boot card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    /// high speed, the installed default
    Hs,
    /// try SDR104 at a start
    Sdr104,
}

impl Setting {
    /// The setting for the value of `SETTING_KEY`.
    pub fn of(value: Option<&str>) -> Setting {
        if value.map(str::trim) == Some(SETTING_SDR104) {
            Setting::Sdr104
        } else {
            Setting::Hs
        }
    }
}

/// What a trial that did not end well does to the next start; the caller names it (`Policy`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Miss {
    /// the next start tries again, up to `Policy::attempts` (the default: every start is a fresh trial)
    #[default]
    Fresh,
    /// the build stays at high speed until the receipt is cleared
    Latch,
}

/// What a miss does, and how many attempts of a build `Miss::Fresh` gets before the build stays at high speed until
/// the owner sets `boot.card_bus` to high speed (which clears the receipt) or a trial of another build starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub miss: Miss,
    pub attempts: u32,
}

impl Default for Policy {
    fn default() -> Policy {
        Policy { miss: Miss::Fresh, attempts: ATTEMPTS }
    }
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
/// must not mix with this one) and the receipt is usable; the trial's device tree must offer SDR104 (`report.max`).
/// With `Miss::Latch` a receipt of the running build, pending or failed, keeps it at high speed; with `Miss::Fresh` it
/// counts the attempt, up to `policy.attempts`.
pub fn decide_start(
    setting: Setting,
    found: &Found,
    running_build: &str,
    update_trial_open: bool,
    report: &Report,
    policy: Policy,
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
        Found::Valid(r) if r.build == running_build => match policy.miss {
            Miss::Latch => Start::StayHs,
            Miss::Fresh if r.attempt >= policy.attempts => Start::Refuse(format!(
                "SDR104 did not succeed in {} attempts of this build: high speed until {} changes",
                r.attempt, SETTING_KEY
            )),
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
    policy: Policy,
) -> Start {
    begin_with(path, setting, Running { build, sha256 }, update_trial_open, report, policy, &write_durable)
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
    policy: Policy,
    write: &impl Fn(&Path, &[u8]) -> io::Result<()>,
) -> Start {
    match decide_start(setting, &load(path), build, update_trial_open, report, policy) {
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

/// Early at every start the loader made, before `begin` (the restart marker's pattern of `update::kexec_missed`): a
/// pending receipt means the previous trial did not end, the message says so once, and the receipt is marked failed
/// and kept, so its attempt counts against `policy.attempts`. With the setting at high speed the receipt is removed:
/// the owner's change starts the count over. An unusable receipt is removed under `Fresh`, kept under `Latch` (a latch
/// needs a person to look).
pub fn on_next_hs_start(path: &Path, setting: Setting, policy: Policy) -> Result<Option<String>, String> {
    let found = load(path);
    let msg = match &found {
        Found::Valid(Receipt { phase: Phase::Pending, build, attempt, .. }) => {
            Some(format!("Card trial {attempt} of {} did not finish (the card or the start-up hung, or the power went off): at high speed", crate::update::short(build)))
        }
        _ => None,
    };
    let remove = || remove_durable(path).map_err(|e| format!("clearing the trial receipt: {e}"));
    match (setting, policy.miss, found) {
        (Setting::Hs, _, Found::Valid(_) | Found::Unusable) | (_, Miss::Fresh, Found::Unusable) => remove()?,
        (_, _, Found::Valid(mut r)) if r.phase == Phase::Pending => {
            r.phase = Phase::Failed;
            r.event = msg.clone().unwrap_or_default();
            r.save_with(path, &write_durable).map_err(|e| format!("writing the trial receipt: {e}"))?;
        }
        _ => {}
    }
    Ok(msg)
}

/// An update between its install and its confirmation (on trial, or a kexec start or a staged candidate under way):
/// its verdict must not mix with a card trial's, and its images must stay where its rollback expects them.
pub fn update_trial_open(st: &State) -> bool {
    st.trial.is_some() || st.kexec.is_some() || st.staged.is_some()
}

/// Is this start a card trial (`TRIAL_WORD` on its command line)?
pub fn trial_start(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|w| w == TRIAL_WORD)
}

/// The command line of a trial start: the running one without the words of a kexec start, with `TRIAL_WORD`.
pub fn trial_cmdline(running: &str) -> String {
    let mut w: Vec<&str> = running
        .split_whitespace()
        .filter(|w| !w.starts_with("oos.card=") && !w.starts_with(crate::update::kexec::KEY))
        .collect();
    w.push(TRIAL_WORD);
    w.join(" ")
}

/// The running build's image from `recovery`, and its SHA-256, only when the update state names it there: the trial
/// starts the image the loader started, never another one (an image written by hand has no entry, and is refused).
pub fn running_image(c: &mut Card, st: &State, running: &str) -> Result<(Vec<u8>, [u8; 32]), String> {
    let cur = st
        .current
        .as_ref()
        .filter(|e| e.build.trim() == running.trim())
        .ok_or("the update state does not name the running build in recovery")?;
    let (img, sha) =
        c.read_image(card::Region::Recovery, cur.len as usize).map_err(|e| format!("reading recovery: {e}"))?;
    if sha != cur.sha256 {
        return Err("recovery does not hold the image the update state names".into());
    }
    Ok((img, sha))
}

fn find_mut<'a>(n: &'a mut Node, f: &dyn Fn(&Node) -> bool) -> Option<&'a mut Node> {
    if f(n) {
        return Some(n);
    }
    n.kids.iter_mut().find_map(|k| find_mut(k, f))
}

fn set(n: &mut Node, name: &str, v: &[u8]) {
    n.props.retain(|p| p.0 != name);
    n.props.push((name.to_string(), v.to_vec()));
}

/// The trial start's device tree: `tree` (the running one) with what `kernel/dts/rk3399-rigol-dho900-uhs.dts` changes,
/// on the host whose unit address is `controller` and on its `vqmmc-supply`: `sd-uhs-sdr50`, `sd-uhs-sdr104`,
/// `max-frequency` 150 MHz; no `regulator-init-microvolt`, a 30 ms `regulator-settling-time-down-us`. Also the maximum
/// the changed host node offers (`bootcard::dt_max`), for `decide_start`.
pub fn trial_tree(tree: &[u8], controller: &str) -> Result<(Vec<u8>, Timing), String> {
    let mut t = Fdt::parse(tree)?;
    let unit = format!("@{controller}");
    let host = find_mut(&mut t.root, &|n| n.name.ends_with(&unit)).ok_or("no card host in the device tree")?;
    set(host, "sd-uhs-sdr50", &[]);
    set(host, "sd-uhs-sdr104", &[]);
    set(host, "max-frequency", &150_000_000u32.to_be_bytes());
    let max = dt_max(|p| host.prop(p).is_some());
    let supply = host
        .prop("vqmmc-supply")
        .and_then(|v| <[u8; 4]>::try_from(v).ok())
        .ok_or("the card host has no vqmmc-supply")?;
    let is_supply = |n: &Node| n.prop("phandle").or(n.prop("linux,phandle")) == Some(&supply[..]);
    let rail = find_mut(&mut t.root, &is_supply).ok_or("the card's IO supply is not in the device tree")?;
    rail.props.retain(|p| p.0 != "regulator-init-microvolt");
    set(rail, "regulator-settling-time-down-us", &30_000u32.to_be_bytes());
    Ok((t.to_bytes(), max))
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

    const FRESH: Policy = Policy { miss: Miss::Fresh, attempts: 9 };
    const LATCH: Policy = Policy { miss: Miss::Latch, attempts: 9 };

    fn start(found: &Found, setting: Setting, open: bool, max: Timing, policy: Policy) -> Start {
        decide_start(setting, found, "b2", open, &report(Some(Timing::Hs), max), policy)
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
        let go = |f: &Found| start(f, Setting::Sdr104, false, Timing::Sdr104, FRESH);
        assert_eq!(go(&Found::Absent), Start::Trial { attempt: 1 });
        assert_eq!(start(&Found::Absent, Setting::Hs, false, Timing::Sdr104, FRESH), Start::StayHs);
        assert_eq!(start(&Found::Absent, Setting::Sdr104, true, Timing::Sdr104, FRESH), Start::StayHs);
        assert_eq!(go(&Found::Unusable), Start::StayHs);
        assert!(matches!(start(&Found::Absent, Setting::Sdr104, false, Timing::Hs, FRESH), Start::Refuse(_)));
        let no_tree = Report { max: None, ..report(None, Timing::Hs) };
        assert!(matches!(
            decide_start(Setting::Sdr104, &Found::Absent, "b2", false, &no_tree, FRESH),
            Start::Refuse(_)
        ));
        // fresh: a receipt of this build only counts the attempt, whatever its phase; another build's starts over
        assert_eq!(go(&receipt("b2", 1, Phase::Pending)), Start::Trial { attempt: 2 });
        assert_eq!(go(&receipt("b2", 4, Phase::Failed)), Start::Trial { attempt: 5 });
        assert_eq!(go(&receipt("b1", 4, Phase::Failed)), Start::Trial { attempt: 1 });
        // latch: this build stays at high speed, a new build gets its own trial
        for phase in [Phase::Pending, Phase::Failed] {
            assert_eq!(start(&receipt("b2", 1, phase), Setting::Sdr104, false, Timing::Sdr104, LATCH), Start::StayHs);
        }
        assert_eq!(
            start(&receipt("b1", 1, Phase::Failed), Setting::Sdr104, false, Timing::Sdr104, LATCH),
            Start::Trial { attempt: 1 }
        );
        assert_eq!(Policy::default(), Policy { miss: Miss::Fresh, attempts: ATTEMPTS });
    }

    // Break it catches: a card that hangs in SDR104 at every start tried for ever (no cap, or a cap that the next
    // start clears), the cap applied to another build, the default policy without a cap
    #[test]
    fn a_fresh_trial_stops_after_its_attempts_until_the_setting_changes() {
        let d = dir("cap");
        let p = d.join("cardmode");
        let sdr = report(Some(Timing::Hs), Timing::Sdr104);
        let policy = Policy::default();
        // each start the loader makes: the leftover first, then the decision; the trial start hangs every time
        let power_on = |setting| {
            on_next_hs_start(&p, setting, policy).unwrap();
            begin_with(&p, setting, RUNNING, false, &sdr, policy, &write_durable)
        };
        for n in 1..=ATTEMPTS {
            assert_eq!(power_on(Setting::Sdr104), Start::Trial { attempt: n });
        }
        for _ in 0..3 {
            assert!(matches!(power_on(Setting::Sdr104), Start::Refuse(m) if m.contains(SETTING_KEY)));
        }
        let Found::Valid(r) = load(&p) else { panic!("receipt") };
        assert_eq!((r.attempt, r.phase), (ATTEMPTS, Phase::Failed));
        // another build gets its own attempts
        assert_eq!(decide_start(Setting::Sdr104, &load(&p), "b3", false, &sdr, policy), Start::Trial { attempt: 1 });
        // the owner sets high speed: the receipt goes, and SDR104 again starts at attempt 1
        assert_eq!(power_on(Setting::Hs), Start::StayHs);
        assert_eq!(load(&p), Found::Absent);
        assert_eq!(power_on(Setting::Sdr104), Start::Trial { attempt: 1 });
        // a good trial clears the count
        finish(&p, &Verdict::Good).unwrap();
        assert_eq!(power_on(Setting::Sdr104), Start::Trial { attempt: 1 });
        let _ = std::fs::remove_dir_all(&d);
    }

    // Break it catches: a trial start not told apart, a kexec install word carried into it, the word twice, an open
    // update missed
    #[test]
    fn the_trial_start_has_its_own_command_line_word() {
        let run = "console=ttyS2 oos.kexec=install,staged root=/dev/ram oos.card=sdr104";
        let c = trial_cmdline(run);
        assert_eq!(c, "console=ttyS2 root=/dev/ram oos.card=sdr104");
        assert!(trial_start(&c) && !trial_start("console=ttyS2 oos.card=sdr1040") && !trial_start(""));
        assert_eq!(Setting::of(Some(" sdr104 ")), Setting::Sdr104);
        for v in [None, Some("hs"), Some("SDR104"), Some("")] {
            assert_eq!(Setting::of(v), Setting::Hs, "{v:?}");
        }
        assert!(!update_trial_open(&State::default()));
        assert!(update_trial_open(&State { trial: Some(0), ..State::default() }));
        assert!(update_trial_open(&State { kexec: Some("b3".into()), ..State::default() }));
        assert!(update_trial_open(&State { staged: Some(Default::default()), ..State::default() }));
    }

    // Break it catches: a trial that starts another image than the running build (a hand-written recovery, an entry of
    // another build, bytes that are not the named image)
    #[test]
    fn the_trial_starts_only_the_image_the_state_names_for_the_running_build() {
        use crate::update::{hash::Sha256, Entry};
        use std::io::{Seek, SeekFrom, Write};
        let d = dir("image");
        let path = d.join("card");
        let img = vec![0x5a; 4096];
        let mut f = std::fs::File::create(&path).unwrap();
        f.seek(SeekFrom::Start(card::Region::Recovery.lba() * card::SECTOR)).unwrap();
        f.write_all(&img).unwrap();
        f.set_len(card::Region::Recovery.lba() * card::SECTOR + (8 << 20)).unwrap();
        let mut c = Card::open(&path, false).unwrap();
        let mut h = Sha256::new();
        h.update(&img);
        let sha = h.finish();
        let entry = Entry { build: "b2 2026".into(), sha256: sha, len: img.len() as u64, release: None };
        let st = State { current: Some(entry.clone()), ..State::default() };
        assert_eq!(running_image(&mut c, &st, "b2 2026\n"), Ok((img, sha)));
        assert!(running_image(&mut c, &st, "b1 2026").is_err());
        assert!(running_image(&mut c, &State::default(), "b2 2026").is_err());
        let other = State { current: Some(Entry { sha256: [1; 32], ..entry }), ..State::default() };
        assert!(running_image(&mut c, &other, "b2 2026").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    fn node(name: &str, props: &[(&str, &[u8])], kids: Vec<Node>) -> Node {
        let props = props.iter().map(|(k, v)| (k.to_string(), v.to_vec())).collect();
        Node { name: name.into(), props, kids }
    }

    // Break it catches: the UHS settings on another host, a supply left at its init voltage or without the settling
    // time, the maximum read before the change, a tree without the host or its supply changed anyway
    #[test]
    fn the_trial_tree_is_the_running_one_with_the_uhs_settings() {
        let ph = 7u32.to_be_bytes();
        let init: &[u8] = &3_000_000u32.to_be_bytes();
        let rail = node("LDO_REG4", &[("phandle", &ph), ("regulator-init-microvolt", init)], vec![]);
        let pmic = node("pmic@1b", &[], vec![rail]);
        let emmc = node("mmc@fe330000", &[("cap-mmc-highspeed", &[])], vec![]);
        let sd = node("mmc@fe320000", &[("cap-sd-highspeed", &[]), ("vqmmc-supply", &ph)], vec![]);
        let tree = |kids| Fdt { root: node("", &[], kids), ..Fdt::default() }.to_bytes();
        let (out, max) = trial_tree(&tree(vec![pmic.clone(), emmc.clone(), sd.clone()]), "fe320000").unwrap();
        assert_eq!(max, Timing::Sdr104);
        let t = Fdt::parse(&out).unwrap();
        let host = t.root.kids.iter().find(|n| n.name == "mmc@fe320000").unwrap();
        assert!(host.prop("sd-uhs-sdr104").is_some() && host.prop("sd-uhs-sdr50").is_some());
        assert_eq!(host.prop("max-frequency"), Some(&150_000_000u32.to_be_bytes()[..]));
        assert_eq!(t.root.kids.iter().find(|n| n.name == "mmc@fe330000"), Some(&emmc));
        let rail = &t.root.kids[0].kids[0];
        assert_eq!(rail.prop("regulator-init-microvolt"), None);
        assert_eq!(rail.prop("regulator-settling-time-down-us"), Some(&30_000u32.to_be_bytes()[..]));
        assert!(trial_tree(&tree(vec![pmic.clone(), emmc]), "fe320000").is_err());
        let no_supply = node("mmc@fe320000", &[("cap-sd-highspeed", &[])], vec![]);
        assert!(trial_tree(&tree(vec![pmic, no_supply]), "fe320000").is_err());
        assert!(trial_tree(&tree(vec![sd]), "fe320000").is_err());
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
            begin_with(p, Setting::Sdr104, RUNNING, false, &sdr, FRESH, &w)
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
        let hs = begin_with(&p, Setting::Hs, RUNNING, false, &sdr, FRESH, &|_: &Path, _: &[u8]| panic!("write"));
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
        let sdr = Setting::Sdr104;
        assert_eq!(on_next_hs_start(&p, sdr, FRESH), Ok(None));
        for policy in [FRESH, LATCH] {
            pending();
            let msg = on_next_hs_start(&p, sdr, policy).unwrap().unwrap();
            assert!(msg.contains("Card trial 2 of b2 did not finish"), "{msg}");
            let Found::Valid(r) = load(&p) else { panic!("receipt") };
            assert_eq!((r.attempt, r.phase, r.event), (2, Phase::Failed, msg));
            assert_eq!(on_next_hs_start(&p, sdr, policy), Ok(None));
            assert!(matches!(load(&p), Found::Valid(_)), "the count stays");
        }
        // the owner's high speed clears it, also a pending one, which is still told
        assert_eq!(on_next_hs_start(&p, Setting::Hs, LATCH), Ok(None));
        assert_eq!(load(&p), Found::Absent);
        pending();
        assert!(on_next_hs_start(&p, Setting::Hs, FRESH).unwrap().is_some());
        assert_eq!(load(&p), Found::Absent);
        std::fs::write(&p, "garbage\n").unwrap();
        assert_eq!(on_next_hs_start(&p, sdr, LATCH), Ok(None));
        assert_eq!(load(&p), Found::Unusable);
        assert_eq!(on_next_hs_start(&p, sdr, FRESH), Ok(None));
        assert_eq!(load(&p), Found::Absent);
        std::fs::write(&p, "garbage\n").unwrap();
        assert_eq!(on_next_hs_start(&p, Setting::Hs, LATCH), Ok(None));
        assert_eq!(load(&p), Found::Absent);
        let _ = std::fs::remove_dir_all(&d);
    }
}
