// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Automatic setup promotion: one storage operation, the latest candidate, and injected stable time; and the safe
//! start (`oos-ui --safe`), which leaves the saved setup out and sets the card's copy aside.

use super::worker::Worker;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

const STABLE: Duration = Duration::from_secs(10);
const MAX_TEXT: usize = 64 * 1024;
/// Set-aside card setups kept by a safe start: `.bad` is the newest, `.bad.2` the oldest.
const KEPT: usize = 3;
type Saved = std::io::Result<String>;

/// Set by a safe start that left the card's setup in place: `Startup::spawn` keeps to RAM for the rest of the process.
static CARD_KEPT: AtomicBool = AtomicBool::new(false);

/// `--safe`, after the setup was left out: removes the RAM copy, sets the card's setup aside and says so on the
/// screen. When the card's setup stays in place, nothing of this process replaces it.
pub(crate) fn safe_start(ui: &mut super::Ui) {
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let (ram, card) = (Path::new("/tmp/oos-ui.setup"), Path::new("/oos/oos-ui.setup"));
    let set_aside = safe_start_in(ui, ram, card, &mounts, Path::new(oos_hal::update::STATE_PATH));
    CARD_KEPT.store(!set_aside, Ordering::Relaxed);
}

/// The card copy automatic storage may replace: none after a safe start that left it in place (`kept`).
fn card_of_run(card: Option<PathBuf>, kept: bool) -> Option<PathBuf> {
    card.filter(|_| !kept)
}

/// The mark of a close that was not clean (drain.rs, `oos-data-close`).
const UNCLEAN: &str = "/tmp/oos-data.unclean";

/// The card copy, none once the close was not clean (`unclean` there): the card stays as it is until the next start,
/// also when the power did not go and the main loop starts the worker again.
fn card_unless_unclean(card: Option<PathBuf>, unclean: &Path) -> Option<PathBuf> {
    card.filter(|_| !unclean.exists())
}

/// What a safe start did with the card's setup.
#[derive(Debug, PartialEq)]
enum Quarantined {
    /// Renamed to the path given.
    SetAside(PathBuf),
    /// The card may be written but holds no setup (one set aside before in the same crash series): nothing to keep.
    NoSetup,
    /// Left in place: the card is not mounted writable, or an image is on trial (or its state unreadable).
    Kept,
}

/// `safe_start` on the files given; whether automatic storage may write the card for the rest of the process: after
/// a setup was set aside, or when there was none to set aside.
fn safe_start_in(ui: &mut super::Ui, ram: &Path, card: &Path, mounts: &str, state: &Path) -> bool {
    drop_ram_copy(ram);
    ui.toast("Safe start: defaults");
    let kept = match quarantine(card, mounts, state) {
        Ok(Quarantined::SetAside(bad)) => {
            eprintln!("oos-ui: safe start: card setup set aside as {}", bad.display());
            return true;
        }
        Ok(Quarantined::NoSetup) => {
            eprintln!("oos-ui: safe start: no card setup to set aside");
            return true;
        }
        Ok(Quarantined::Kept) => "left in place".to_string(),
        Err(e) => format!("not set aside: {}", e),
    };
    eprintln!("oos-ui: safe start: card setup {}; setups of this run are kept in RAM only", kept);
    false
}

/// Removes the RAM copy, so a restart without `--safe` in this boot does not load it again. When it cannot be removed
/// (its directory not writable), it is emptied instead: an empty setup restores the defaults. Both failures are
/// logged; nothing else can be done about it.
fn drop_ram_copy(ram: &Path) {
    let Err(e) = std::fs::remove_file(ram) else { return };
    if e.kind() == ErrorKind::NotFound {
        return;
    }
    eprintln!("oos-ui: safe start: {}: not removed: {}", ram.display(), e);
    match std::fs::write(ram, "") {
        Ok(()) => eprintln!("oos-ui: safe start: {}: emptied instead", ram.display()),
        Err(e) => eprintln!("oos-ui: safe start: {}: not emptied either: {}", ram.display(), e),
    }
}

/// Renames `card` to `<card>.bad`, the older ones on to `.bad.1` and `.bad.2`, the oldest dropped; the directory
/// synced. Kept when its directory is not mounted writable by the text of /proc/mounts (`mounts`), or the update
/// state (`state`) names an image on trial or cannot be read: the start-up watcher judges a trial, and a set-aside
/// setup must not count against the image. NoSetup when the card may be written but holds no `card`. An error
/// leaves `card` itself in place (older `.bad` copies may have moved on already).
fn quarantine(card: &Path, mounts: &str, state: &Path) -> std::io::Result<Quarantined> {
    quarantine_with(card, mounts, state, oos_hal::fsutil::sync_dir)
}

/// `quarantine` with the directory sync given (`sync`). Once `card` is renamed it counts as set aside: a failed sync
/// is only logged, since the rename is done and later writes to the card are fine.
fn quarantine_with(
    card: &Path,
    mounts: &str,
    state: &Path,
    sync: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<Quarantined> {
    let Some(dir) = card.parent() else { return Ok(Quarantined::Kept) };
    if !writable(mounts, dir) || oos_hal::update::State::load(state).map_or(true, |s| s.trial.is_some()) {
        return Ok(Quarantined::Kept);
    }
    if !card.is_file() {
        return Ok(Quarantined::NoSetup);
    }
    let bad = |n: usize| {
        let mut name = card.as_os_str().to_owned();
        name.push(if n == 0 { ".bad".to_string() } else { format!(".bad.{}", n) });
        PathBuf::from(name)
    };
    for n in (1..KEPT).rev() {
        match std::fs::rename(bad(n - 1), bad(n)) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    std::fs::rename(card, bad(0))?;
    if let Err(e) = sync(card) {
        eprintln!("oos-ui: safe start: {}: directory not synced: {}", card.display(), e);
    }
    Ok(Quarantined::SetAside(bad(0)))
}

/// `dir` is a mount point and mounted read-write: the last line for it in /proc/mounts counts.
pub(super) fn writable(mounts: &str, dir: &Path) -> bool {
    let at = |l: &&str| l.split_whitespace().nth(1).is_some_and(|m| Path::new(m) == dir);
    mounts.lines().rfind(at).and_then(|l| l.split_whitespace().nth(3)).is_some_and(|o| o.split(',').any(|o| o == "rw"))
}

pub(crate) struct Startup {
    worker: Option<Worker<String, Saved>>,
    candidate: Option<(String, Duration)>,
    persisted: Option<String>,
    retry_at: Duration,
    retry_delay: Duration,
}

impl Startup {
    pub(crate) fn spawn(temporary: PathBuf, card: Option<PathBuf>) -> Self {
        let card = card_unless_unclean(card_of_run(card, CARD_KEPT.load(Ordering::Relaxed)), Path::new(UNCLEAN));
        Self::spawn_with(temporary, |temporary| {
            Worker::spawn("startup-store", move |text: String| {
                if !crate::store::setup_on_card(card.as_deref(), &text) {
                    return Err(std::io::Error::other("startup setup card write failed"));
                }
                let opts = oos_hal::fsutil::Opts { dir_sync: oos_hal::fsutil::DirSync::Required, ..Default::default() };
                oos_hal::fsutil::write_atomic(&temporary, text.as_bytes(), &opts)?;
                Ok(text)
            })
        })
    }

    fn spawn_with(
        temporary: PathBuf,
        spawn_worker: impl FnOnce(PathBuf) -> std::io::Result<Worker<String, Saved>>,
    ) -> Self {
        let persisted = std::fs::read_to_string(&temporary).ok();
        let worker = match spawn_worker(temporary) {
            Ok(w) => Some(w),
            Err(e) => {
                eprintln!("oos-ui: automatic setup storage unavailable: {}", e);
                None
            }
        };
        Self { worker, candidate: None, persisted, retry_at: Duration::ZERO, retry_delay: Duration::ZERO }
    }

    #[cfg(test)]
    pub(crate) fn pending(&self) -> bool {
        self.worker.as_ref().is_some_and(Worker::busy)
    }

    /// Finish the latest candidate, close admission and join before the caller closes storage.
    /// A deliberate exit can wait for storage; a timeout must never permit writes after data_close.
    pub(crate) fn flush(&mut self, text: String) {
        let report = |e: &dyn std::fmt::Display| eprintln!("oos-ui: startup flush: {}", e);
        let needs_flush = |persisted: Option<&str>| text.len() <= MAX_TEXT && persisted != Some(text.as_str());
        let Some(mut w) = self.worker.take() else {
            if needs_flush(self.persisted.as_deref()) {
                report(&"latest setup skipped: storage worker unavailable");
            }
            return;
        };
        let finish = |w: &mut Worker<String, Saved>| w.finish().map_err(std::io::Error::other).and_then(|r| r);
        if w.busy() {
            match finish(&mut w) {
                Ok(saved) => self.persisted = Some(saved),
                Err(e) => report(&e),
            }
        }
        if needs_flush(self.persisted.as_deref()) {
            match w.submit(text) {
                Ok(()) => match finish(&mut w) {
                    Ok(saved) => self.persisted = Some(saved),
                    Err(e) => report(&e),
                },
                Err(e) => report(&e),
            }
        }
        if let Err(e) = w.stop() {
            eprintln!("oos-ui: startup storage shutdown: {}", e);
        }
    }

    /// Every observed edit, even while a save runs, restarts the stability window.
    pub(crate) fn observe(&mut self, text: String, now: Duration, startup_done: bool) {
        if text.len() > MAX_TEXT {
            self.candidate = None;
            return;
        }
        if !startup_done {
            self.candidate = None;
        } else if self.candidate.as_ref().is_none_or(|(old, _)| *old != text) {
            self.candidate = Some((text, now));
        }
        let Some(w) = self.worker.as_mut() else { return };
        match w.poll() {
            Ok(Ok(saved)) => {
                self.persisted = Some(saved);
                self.retry_delay = Duration::ZERO;
            }
            Ok(Err(e)) => {
                if self.retry_delay.is_zero() {
                    eprintln!("oos-ui: {}", e);
                }
                self.retry_delay = (self.retry_delay * 2).max(Duration::from_secs(1)).min(STABLE);
                self.retry_at = now + self.retry_delay;
            }
            Err(TryRecvError::Disconnected) => {
                eprintln!("oos-ui: automatic setup storage worker stopped");
                self.worker = None;
                return;
            }
            Err(TryRecvError::Empty) => {}
        }
        let Some((text, since)) = self.candidate.as_ref() else { return };
        if startup_done
            && !w.busy()
            && now >= self.retry_at
            && now.saturating_sub(*since) >= STABLE
            && self.persisted.as_ref() != Some(text)
            && w.submit(text.clone()).is_err()
        {
            self.worker = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manual() -> (Startup, std::sync::mpsc::Receiver<String>, std::sync::mpsc::SyncSender<Saved>) {
        let (worker, jobs, results) = Worker::manual();
        (
            Startup {
                worker: Some(worker),
                candidate: None,
                persisted: None,
                retry_at: Duration::ZERO,
                retry_delay: Duration::ZERO,
            },
            jobs,
            results,
        )
    }
    fn at(s: &mut Startup, text: &str, seconds: u64) {
        s.observe(text.into(), Duration::from_secs(seconds), true);
    }

    #[test]
    fn a_crashing_candidate_cannot_replace_the_working_setup() {
        let (mut s, jobs, _results) = manual();
        at(&mut s, "candidate", 0);
        at(&mut s, "candidate", 9);
        assert!(jobs.try_recv().is_err());
        at(&mut s, "candidate", 10);
        assert_eq!(jobs.try_recv().unwrap(), "candidate");
    }

    #[test]
    fn transient_edits_and_startup_wait_restart_the_stability_window() {
        let (mut s, jobs, _results) = manual();
        at(&mut s, "a", 0);
        at(&mut s, "b", 9);
        at(&mut s, "a", 10);
        at(&mut s, "a", 19);
        assert!(jobs.try_recv().is_err());
        s.observe("a".into(), Duration::from_secs(20), false);
        at(&mut s, "a", 21);
        at(&mut s, "a", 30);
        assert!(jobs.try_recv().is_err());
        at(&mut s, "a", 31);
        assert_eq!(jobs.try_recv().unwrap(), "a");
    }

    #[test]
    fn a_stalled_save_coalesces_edits_and_never_blocks_the_caller() {
        let (mut s, jobs, results) = manual();
        at(&mut s, "a", 0);
        at(&mut s, "a", 10);
        assert_eq!(jobs.try_recv().unwrap(), "a");
        for n in 11..1000 {
            at(&mut s, &n.to_string(), n);
        }
        assert!(jobs.try_recv().is_err());
        results.send(Ok("a".into())).unwrap();
        at(&mut s, "999", 1009);
        assert_eq!(jobs.try_recv().unwrap(), "999");
    }

    #[test]
    fn failed_saves_remain_dirty_and_retry_after_backoff() {
        let (mut s, jobs, results) = manual();
        at(&mut s, "a", 0);
        at(&mut s, "a", 10);
        assert_eq!(jobs.try_recv().unwrap(), "a");
        results.send(Err(std::io::Error::other("disk full"))).unwrap();
        at(&mut s, "a", 11);
        assert!(jobs.try_recv().is_err());
        at(&mut s, "a", 12);
        assert_eq!(jobs.try_recv().unwrap(), "a");
        results.send(Ok("a".into())).unwrap();
        at(&mut s, "a", 13);
        at(&mut s, "a", 200);
        assert!(jobs.try_recv().is_err());
    }

    #[test]
    fn flush_after_worker_start_failure_leaves_the_saved_setup_in_place() {
        let dir = std::env::temp_dir().join(format!("oos-startup-flush-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("setup");
        std::fs::write(&path, "previous setup").unwrap();
        let mut s = Startup::spawn_with(path.clone(), |_| Err(std::io::Error::other("injected spawn failure")));
        s.flush("previous setup".into());
        s.flush("x".repeat(MAX_TEXT + 1));
        eprintln!("flushing changed setup");
        s.flush("x".repeat(MAX_TEXT));
        let saved = std::fs::read_to_string(&path);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert_eq!(saved.unwrap(), "previous setup");
        assert_eq!(s.persisted.as_deref(), Some("previous setup"));
    }

    #[test]
    fn flush_reports_only_a_changed_eligible_setup_after_worker_start_fails() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ui::startup_store::tests::flush_after_worker_start_failure_leaves_the_saved_setup_in_place",
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let log = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            log,
            concat!(
                "oos-ui: automatic setup storage unavailable: injected spawn failure\n",
                "flushing changed setup\n",
                "oos-ui: startup flush: latest setup skipped: storage worker unavailable\n",
            ),
        );
    }

    #[test]
    fn shutdown_waits_for_admitted_and_latest_writes_then_joins_the_writer() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc,
        };
        let (entered, started) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let (writes, written) = mpsc::channel();
        let exited = Arc::new(AtomicBool::new(false));
        struct OnExit(Arc<AtomicBool>);
        impl Drop for OnExit {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let on_exit = OnExit(exited.clone());
        let mut s = manual().0;
        s.worker = Some(
            Worker::spawn("startup-shutdown", move |text: String| {
                let _ = &on_exit;
                entered.send(()).unwrap();
                gate.recv().unwrap();
                writes.send(text.clone()).unwrap();
                Ok(text)
            })
            .unwrap(),
        );
        at(&mut s, "admitted", 0);
        at(&mut s, "admitted", 10);
        let bound = Duration::from_secs(60); // Only a hang guard, not a storage deadline.
        started.recv_timeout(bound).unwrap();
        let (finished, completion) = mpsc::channel();
        let closing = std::thread::spawn(move || {
            s.flush("latest".into());
            // This is the boundary at which the caller may run data_close.
            assert!(s.worker.is_none(), "write admission remains closed");
            assert!(exited.load(Ordering::SeqCst), "writer must be joined before storage closes");
            assert_eq!(s.persisted.as_deref(), Some("latest"));
            at(&mut s, "after close", 120);
            assert!(s.worker.is_none());
            finished.send(()).unwrap();
        });
        release.send(()).unwrap();
        assert_eq!(written.recv_timeout(bound).unwrap(), "admitted");
        started.recv_timeout(bound).unwrap();
        release.send(()).unwrap();
        assert_eq!(written.recv_timeout(bound).unwrap(), "latest");
        completion.recv_timeout(bound).expect("shutdown did not finish");
        closing.join().unwrap();
    }

    /// A card directory of its own, mounted as `options` says (None: not mounted), and an update state.
    struct Card {
        dir: PathBuf,
        mounts: String,
    }
    impl Card {
        fn new(name: &str, options: Option<&str>) -> Card {
            let dir = std::env::temp_dir().join(format!("oos-safe-{}-{}", name, std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir(&dir).unwrap();
            let mounts =
                options.map_or(String::new(), |o| format!("/dev/mmcblk1p5 {} ext4 {},noatime 0 0\n", dir.display(), o));
            Card { dir, mounts: format!("proc /proc proc rw 0 0\n{}", mounts) }
        }
        fn setup(&self) -> PathBuf {
            self.dir.join("oos-ui.setup")
        }
        fn read(&self, name: &str) -> Option<String> {
            std::fs::read_to_string(self.dir.join(name)).ok()
        }
        fn safe(&self) -> Option<PathBuf> {
            match quarantine(&self.setup(), &self.mounts, &self.dir.join("state")).unwrap() {
                Quarantined::SetAside(bad) => Some(bad),
                _ => None,
            }
        }
    }
    impl Drop for Card {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn safe_start_sets_the_card_setup_aside_and_keeps_three() {
        let card = Card::new("rotate", Some("rw"));
        assert_eq!(card.safe(), None, "no setup on the card: nothing to set aside");
        for n in 1..=4 {
            std::fs::write(card.setup(), format!("setup {}", n)).unwrap();
            assert_eq!(card.safe(), Some(card.dir.join("oos-ui.setup.bad")));
        }
        assert_eq!(card.read("oos-ui.setup"), None);
        assert_eq!(card.read("oos-ui.setup.bad").as_deref(), Some("setup 4"));
        assert_eq!(card.read("oos-ui.setup.bad.1").as_deref(), Some("setup 3"));
        assert_eq!(card.read("oos-ui.setup.bad.2").as_deref(), Some("setup 2"));
        assert_eq!(std::fs::read_dir(&card.dir).unwrap().count(), 3, "the oldest is dropped");
    }

    #[test]
    fn safe_start_leaves_a_card_alone_that_is_absent_read_only_or_on_trial() {
        for (name, options, state) in [
            ("absent", None, None),
            ("ro", Some("ro"), None),
            ("trial", Some("rw"), Some("current.build 20261205-120000\ntrial 1\nmode oneshot\n")),
        ] {
            let card = Card::new(name, options);
            std::fs::write(card.setup(), "kept").unwrap();
            if let Some(state) = state {
                std::fs::write(card.dir.join("state"), state).unwrap();
            }
            assert_eq!(card.safe(), None, "{}", name);
            assert_eq!(card.read("oos-ui.setup").as_deref(), Some("kept"), "{}", name);
            assert_eq!(card.read("oos-ui.setup.bad"), None, "{}", name);
        }
        let card = Card::new("remounted", Some("rw"));
        std::fs::write(card.setup(), "kept").unwrap();
        let ro = format!("{}/dev/mmcblk1p5 {} ext4 ro 0 0\n", card.mounts, card.dir.display());
        assert_eq!(
            quarantine(&card.setup(), &ro, &card.dir.join("state")).unwrap(),
            Quarantined::Kept,
            "the last line counts"
        );
        std::fs::write(card.dir.join("state"), "trial 0\n").unwrap();
        assert_eq!(card.safe(), None, "a trial not started yet is pending too");
        std::fs::write(card.dir.join("state"), "current.build 20261205-120000\nmode oneshot\n").unwrap();
        assert!(card.safe().is_some(), "a confirmed image is no trial");
    }

    #[test]
    fn after_a_safe_start_the_defaults_replace_only_a_card_setup_set_aside_and_only_after_the_window() {
        let trial = "current.build 20261205-120000\ntrial 1\nmode oneshot\n";
        for (name, state, set_aside) in [("window", None, true), ("window-trial", Some(trial), false)] {
            let card = Card::new(name, Some("rw"));
            let ram = card.dir.join("ram.setup");
            std::fs::write(card.setup(), "crashing").unwrap();
            std::fs::write(&ram, "crashing").unwrap();
            if let Some(state) = state {
                std::fs::write(card.dir.join("state"), state).unwrap();
            }
            let mut ui = crate::ui::Ui::new(crate::wave::Source::Demo { t: 0.0 });
            let state = card.dir.join("state");
            assert_eq!(safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &state), set_aside, "{}", name);
            assert_eq!(crate::ui::testkit::toast_text(&ui), Some("Safe start: defaults"));
            assert!(!ram.exists(), "{}: a restart without --safe must not find the RAM copy", name);
            let kept = card.read("oos-ui.setup");
            let mut s = Startup::spawn(ram.clone(), card_of_run(Some(card.setup()), !set_aside));
            at(&mut s, "defaults", 0);
            at(&mut s, "defaults", 9);
            assert!(!s.pending());
            assert_eq!(card.read("oos-ui.setup"), kept, "{}: nothing written before the window", name);
            at(&mut s, "defaults", 10);
            assert!(s.pending());
            s.flush("defaults".into());
            assert_eq!(std::fs::read_to_string(&ram).unwrap(), "defaults", "{}", name);
            let (card_now, bad) = if set_aside { ("defaults", Some("crashing")) } else { ("crashing", None) };
            assert_eq!(card.read("oos-ui.setup").as_deref(), Some(card_now), "{}", name);
            assert_eq!(card.read("oos-ui.setup.bad").as_deref(), bad, "{}", name);
        }
    }

    // Break it catches: the setup worker the main loop starts again after a power action that did not go, writing
    // the card although the drain gave up (writes stay refused until the next start, drain.rs)
    #[test]
    fn after_an_unclean_close_the_setup_stays_in_ram() {
        let card = Card::new("unclean", Some("rw"));
        let mark = card.dir.join("oos-data.unclean");
        assert_eq!(card_unless_unclean(Some(card.setup()), &mark), Some(card.setup()));
        std::fs::write(&mark, "").unwrap();
        assert_eq!(card_unless_unclean(Some(card.setup()), &mark), None);
    }

    #[test]
    fn a_second_safe_start_of_a_crash_series_still_lets_the_defaults_reach_the_card() {
        let card = Card::new("series", Some("rw"));
        let ram = card.dir.join("ram.setup");
        std::fs::write(card.setup(), "crashing").unwrap();
        let state = card.dir.join("state");
        let mut ui = crate::ui::Ui::new(crate::wave::Source::Demo { t: 0.0 });
        assert!(safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &state), "the first sets it aside");
        assert_eq!(quarantine(&card.setup(), &card.mounts, &state).unwrap(), Quarantined::NoSetup);
        assert!(safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &state), "nothing to keep: card allowed");
        assert_eq!(card.read("oos-ui.setup.bad").as_deref(), Some("crashing"), "the set-aside copy stays");
        let mut s = Startup::spawn(ram.clone(), card_of_run(Some(card.setup()), false));
        at(&mut s, "defaults", 0);
        at(&mut s, "defaults", 10);
        s.flush("defaults".into());
        assert_eq!(card.read("oos-ui.setup").as_deref(), Some("defaults"));
        assert_eq!(card.read("oos-ui.setup.bad").as_deref(), Some("crashing"));
    }

    #[test]
    fn safe_start_removes_the_ram_copy_also_when_the_card_is_absent() {
        let card = Card::new("ram", None);
        let ram = card.dir.join("ram.setup");
        std::fs::write(&ram, "crashing").unwrap();
        std::fs::write(card.setup(), "kept").unwrap();
        let mut ui = crate::ui::Ui::new(crate::wave::Source::Demo { t: 0.0 });
        assert!(!safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &card.dir.join("state")));
        assert!(!ram.exists());
        assert_eq!(card.read("oos-ui.setup").as_deref(), Some("kept"));
        assert!(!safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &card.dir.join("state")), "no RAM copy");
        assert_eq!(card_of_run(Some(card.setup()), true), None);
    }

    #[test]
    fn a_failed_directory_sync_after_the_rename_still_counts_as_set_aside() {
        let card = Card::new("sync", Some("rw"));
        std::fs::write(card.setup(), "crashing").unwrap();
        let failing = |_: &Path| Err(std::io::Error::other("injected sync failure"));
        let bad = card.dir.join("oos-ui.setup.bad");
        assert_eq!(
            quarantine_with(&card.setup(), &card.mounts, &card.dir.join("state"), failing).unwrap(),
            Quarantined::SetAside(bad)
        );
        assert_eq!(card.read("oos-ui.setup"), None);
        assert_eq!(card.read("oos-ui.setup.bad").as_deref(), Some("crashing"));
    }

    #[test]
    fn a_failed_rotation_leaves_the_card_setup_in_place_and_keeps_to_ram() {
        let card = Card::new("rotation", Some("rw"));
        std::fs::write(card.setup(), "crashing").unwrap();
        std::fs::write(card.dir.join("oos-ui.setup.bad.1"), "older").unwrap();
        // `.bad.1` cannot move onto a directory that is not empty: the rotation fails before the card's rename
        std::fs::create_dir(card.dir.join("oos-ui.setup.bad.2")).unwrap();
        std::fs::write(card.dir.join("oos-ui.setup.bad.2").join("x"), "").unwrap();
        assert!(quarantine(&card.setup(), &card.mounts, &card.dir.join("state")).is_err());
        assert_eq!(card.read("oos-ui.setup").as_deref(), Some("crashing"));
        let mut ui = crate::ui::Ui::new(crate::wave::Source::Demo { t: 0.0 });
        let ram = card.dir.join("ram.setup");
        assert!(!safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &card.dir.join("state")), "RAM only");
        assert_eq!(card.read("oos-ui.setup").as_deref(), Some("crashing"));
    }

    #[test]
    fn a_ram_copy_that_cannot_be_removed_is_emptied() {
        use std::os::unix::fs::PermissionsExt;
        let card = Card::new("ram-locked", None);
        let tmp = card.dir.join("tmp");
        std::fs::create_dir(&tmp).unwrap();
        let ram = tmp.join("oos-ui.setup");
        std::fs::write(&ram, "crashing").unwrap();
        let mode = |m: u32| std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o555);
        drop_ram_copy(&ram);
        let left = std::fs::read_to_string(&ram);
        mode(0o755);
        match left {
            // the directory refused the removal, the file itself could still be written
            Ok(text) => assert_eq!(text, "", "an empty setup restores the defaults"),
            // a user the directory's mode does not hold back (root) removed it
            Err(e) => assert_eq!(e.kind(), ErrorKind::NotFound),
        }
        let (m, bad) = crate::store::parse_setup_lenient("");
        assert!(bad.is_empty());
        assert!(m == crate::model::Model::default(), "an empty setup is the default setup");
    }

    #[test]
    fn worker_failure_and_oversized_text_disable_writes_safely() {
        let (mut s, jobs, results) = manual();
        at(&mut s, "a", 0);
        s.observe("x".repeat(MAX_TEXT + 1), Duration::from_secs(10), true);
        assert!(jobs.try_recv().is_err());
        drop(results);
        at(&mut s, "a", 100);
        assert!(s.worker.is_none());
    }
}
