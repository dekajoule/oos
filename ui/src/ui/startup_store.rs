// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Automatic setup promotion: one storage operation, the latest candidate, and injected stable time.

use super::worker::Worker;
use std::path::PathBuf;
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

const STABLE: Duration = Duration::from_secs(10);
const MAX_TEXT: usize = 64 * 1024;
type Saved = std::io::Result<String>;

pub(crate) struct Startup {
    worker: Option<Worker<String, Saved>>,
    candidate: Option<(String, Duration)>,
    persisted: Option<String>,
    retry_at: Duration,
    retry_delay: Duration,
}

impl Startup {
    pub(crate) fn spawn(temporary: PathBuf, card: Option<PathBuf>) -> Self {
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
