// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The end of oos-ui within one deadline (docs/boot.md, "Closing oos-ui"): the setup is flushed, every worker is asked
//! to stop and waited for until the deadline, and the display is released once nothing that may use its buffers runs.
//! A worker that has not stopped by then is left running and named in the log; it keeps what it owns (its records,
//! its buffers) until the process ends, so nothing is freed under it.
//!
//! The job workers and services of the screen hold a `Running` from `running` in their thread: the close sees them
//! (`workers`) without knowing their owners. A worker that has its thread's handle gives a `Pending::thread`.

use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The parts of the close, from its start: the setup flush ends by `flush`, the workers are waited for until `join`;
/// the rest of `BOUND` is for releasing the display and the log.
pub struct Bounds {
    pub flush: Duration,
    pub join: Duration,
}

/// The whole close at most: `oos-update` sends SIGTERM for 3 s before SIGKILL (its `stop_ui`).
pub const BOUND: Duration = Duration::from_millis(2500);

/// oos-ui on the scope.
pub const DEVICE: Bounds = Bounds { flush: Duration::from_millis(1500), join: Duration::from_millis(2200) };
// the flush comes before the wait, and the wait leaves 300 ms of the bound for the display and the log
const _: () = assert!(DEVICE.flush.as_millis() < DEVICE.join.as_millis());
const _: () = assert!(DEVICE.join.as_millis() + 300 <= BOUND.as_millis());

/// A worker asked to stop, and how to see that it has.
pub struct Pending {
    name: String,
    done: Box<dyn FnMut() -> bool>,
    /// it may still use the display's scan-out buffers (the GPU helper): they are released only once it has stopped
    display: bool,
}

impl Pending {
    /// `name` has stopped once `done` says so.
    pub fn new(name: &str, done: impl FnMut() -> bool + 'static) -> Pending {
        Pending { name: name.into(), done: Box::new(done), display: false }
    }

    /// The thread of `handle`: stopped once its function has returned; joined then, and a panic is logged.
    pub fn thread(name: &str, handle: JoinHandle<()>) -> Pending {
        let mut handle = Some(handle);
        let who = name.to_string();
        Pending::new(name, move || {
            if handle.as_ref().is_some_and(|h| !h.is_finished()) {
                return false;
            }
            if handle.take().is_some_and(|h| h.join().is_err()) {
                eprintln!("oos-ui: shutdown: {} panicked", who);
            }
            true
        })
    }

    /// It may use the display's buffers until it has stopped.
    pub fn display(mut self) -> Pending {
        self.display = true;
        self
    }
}

/// The workers that run, by name: each thread holds its `Running`, so it counts as stopped once its function has
/// returned or unwound.
pub struct Registry(Mutex<Vec<(String, Weak<()>)>>);

/// Held by a worker's thread for as long as it runs (`running`).
pub struct Running {
    _token: Arc<()>,
}

impl Registry {
    pub const fn new() -> Registry {
        Registry(Mutex::new(Vec::new()))
    }

    /// A worker `name` begins: its thread holds what this returns. Made before the thread starts, so a thread not yet
    /// running counts too.
    pub fn running(&self, name: &str) -> Running {
        let token = Arc::new(());
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|(_, w)| w.strong_count() > 0);
        all.push((name.into(), Arc::downgrade(&token)));
        Running { _token: token }
    }

    /// The workers that still run, to be waited for (their owners have asked them to stop).
    pub fn pending(&self) -> Vec<Pending> {
        let all = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        let live = all.into_iter().filter(|(_, w)| w.strong_count() > 0);
        live.map(|(name, w)| Pending::new(&name, move || w.strong_count() == 0)).collect()
    }
}

impl Default for Registry {
    fn default() -> Registry {
        Registry::new()
    }
}

/// The workers of oos-ui (`ui::worker::Worker`, `ui::service::Service`, the measurement thread, the live picture's
/// encoder).
static WORKERS: Registry = Registry::new();

/// A worker of oos-ui begins (`Registry::running`).
pub fn running(name: &str) -> Running {
    WORKERS.running(name)
}

/// The workers of oos-ui that still run.
pub fn workers() -> Vec<Pending> {
    WORKERS.pending()
}

/// Waits for every one of `pending` until `deadline`, never longer; returns those that have not stopped by then.
pub fn wait(mut pending: Vec<Pending>, deadline: Instant) -> Vec<Pending> {
    loop {
        pending.retain_mut(|p| !(p.done)());
        let now = Instant::now();
        if pending.is_empty() || now >= deadline {
            return pending;
        }
        std::thread::sleep(Duration::from_millis(2).min(deadline - now));
    }
}

/// What the close did: how long it took, the workers left running, whether the display was released.
pub struct Report {
    pub took: Duration,
    pub left: Vec<String>,
    pub released: bool,
}

/// A display whose scan-out buffers the GPU helper may draw into (`drm::Display`).
pub trait Display {
    /// The output turned off and freed (the monitor).
    fn close(self);
    /// The mode from before oos-ui set again, its buffers freed (the panel).
    fn restore(&mut self);
    /// Its DRM file left open until the process ends.
    fn keep_open(self);
}

/// The close of oos-ui once its loop has ended: `flush` the setup (it is given the time to end by), `ask` every worker
/// to stop (what it returns is waited for until `bounds.join`), then the displays: the `monitor` closed and the
/// `panel` restored, unless a worker that may use their buffers is still running; then both are left as they are to
/// the process exit. Each step waits only until its part of the one deadline, so a slow one leaves the time of the
/// others. The panel's DRM file stays open until the process ends in either case.
pub fn close<D: Display>(
    bounds: &Bounds,
    flush: impl FnOnce(Instant),
    ask: impl FnOnce() -> Vec<Pending>,
    mut panel: D,
    mut monitor: Option<D>,
) -> Report {
    let start = Instant::now();
    flush(start + bounds.flush);
    let left = wait(ask(), start + bounds.join);
    let names: Vec<String> = left.iter().map(|p| p.name.clone()).collect();
    let released = !left.iter().any(|p| p.display);
    if released {
        if let Some(m) = monitor.take() {
            m.close();
        }
        panel.restore();
    } else {
        eprintln!("oos-ui: shutdown: the displays are left to the process exit, their buffers may still be in use");
    }
    if let Some(m) = monitor {
        m.keep_open();
    }
    panel.keep_open();
    // dropped only now: a thread left running is detached, and keeps what it owns
    drop(left);
    let took = start.elapsed();
    if names.is_empty() {
        eprintln!("oos-ui: shutdown in {:.2} s", took.as_secs_f64());
    } else {
        eprintln!("oos-ui: shutdown in {:.2} s; not stopped, left running: {}", took.as_secs_f64(), names.join(", "));
    }
    Report { took, left: names, released }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::mpsc;

    /// A display that writes what is done with it into `log`; one dropped without `close` or `keep_open` says so.
    struct Fake(&'static str, Rc<RefCell<Vec<String>>>);

    impl Fake {
        fn pair() -> (Fake, Option<Fake>, Rc<RefCell<Vec<String>>>) {
            let log = Rc::new(RefCell::new(Vec::new()));
            (Fake("panel", log.clone()), Some(Fake("monitor", log.clone())), log)
        }
        fn say(&self, what: &str) {
            self.1.borrow_mut().push(format!("{} {}", self.0, what));
        }
    }

    impl Display for Fake {
        fn close(self) {
            self.say("closed");
            std::mem::forget(self);
        }
        fn restore(&mut self) {
            self.say("restored");
        }
        fn keep_open(self) {
            self.say("kept open");
            std::mem::forget(self);
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.say("dropped, its DRM file closed");
        }
    }

    /// A panel nobody looks at, for the tests about the workers.
    fn panel() -> Fake {
        Fake("panel", Rc::default())
    }

    /// Longer than any bound here: a wait that is not bounded shows as a close that takes this long.
    const STUBBORN: Duration = Duration::from_secs(20);
    const SHORT: Bounds = Bounds { flush: Duration::from_millis(100), join: Duration::from_millis(200) };

    /// A worker that ignores the request to stop: it ends only when told, or after `STUBBORN`.
    fn stubborn(registry: &Registry, name: &str, buffer: Arc<Vec<u8>>) -> mpsc::Sender<()> {
        let (tx, rx) = mpsc::channel::<()>();
        let running = registry.running(name);
        std::thread::spawn(move || {
            let _running = running;
            let _ = rx.recv_timeout(STUBBORN);
            assert_eq!(buffer[0], 42, "the buffer is still there");
        });
        tx
    }

    #[test]
    fn a_worker_that_ignores_stop_is_left_past_the_deadline_and_named() {
        let registry = Registry::new();
        let release = stubborn(&registry, "stubborn", Arc::new(vec![42]));
        let (quit, gone) = mpsc::channel::<()>();
        let running = registry.running("polite");
        std::thread::spawn(move || {
            let _running = running;
            let _ = gone.recv();
        });
        let report = close(
            &SHORT,
            |_| {},
            || {
                drop(quit);
                registry.pending()
            },
            panel(),
            None,
        );
        assert_eq!(report.left, ["stubborn"]);
        assert!(report.took >= SHORT.join, "it waited until the deadline: {:?}", report.took);
        assert!(report.took < STUBBORN / 4, "it did not wait for the worker: {:?}", report.took);
        release.send(()).unwrap();
    }

    #[test]
    fn the_close_never_exceeds_its_bound() {
        let registry = Registry::new();
        let _release = stubborn(&registry, "stubborn", Arc::new(vec![42]));
        let (start, mut flushed) = (Instant::now(), None);
        let (panel, monitor, log) = Fake::pair();
        let report = close(
            &SHORT,
            |until| {
                // a setup writer that hangs: the flush waits until its part of the deadline, no longer
                std::thread::sleep(until.saturating_duration_since(Instant::now()));
                flushed = Some(start.elapsed());
            },
            || {
                let mut p = registry.pending();
                // a helper that is not reaped within the stubborn worker's time
                p.push(Pending::new("gpu-helper", move || start.elapsed() > STUBBORN).display());
                p
            },
            panel,
            monitor,
        );
        // neither is released under a running helper: both DRM files stay open until the process exit
        assert_eq!(*log.borrow(), ["monitor kept open", "panel kept open"]);
        assert!(flushed.unwrap() >= SHORT.flush);
        assert_eq!(report.left, ["stubborn", "gpu-helper"]);
        assert!(!report.released);
        // at least until the deadline, and far from the stubborn worker's time: no step waited past its part
        assert!(report.took >= SHORT.join && report.took < STUBBORN / 4, "{:?}", report.took);
    }

    #[test]
    fn buffers_outlive_their_last_user() {
        let registry = Registry::new();
        let buffer = Arc::new(vec![42u8; 1 << 16]);
        let weak = Arc::downgrade(&buffer);
        let release = stubborn(&registry, "measure", buffer);
        let report = close(&SHORT, |_| {}, || registry.pending(), panel(), None);
        assert_eq!(report.left, ["measure"]);
        assert!(weak.upgrade().is_some(), "the worker left running keeps its buffer");
        release.send(()).unwrap();
        // once it has ended, the buffer goes with it
        let t = Instant::now();
        while weak.upgrade().is_some() {
            assert!(t.elapsed() < STUBBORN, "the worker did not end");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn workers_that_stop_are_joined_and_the_display_released() {
        let registry = Registry::new();
        let (quit, gone) = mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let _ = gone.recv();
        });
        let ended = registry.running("ended");
        drop(ended);
        let (panel, monitor, log) = Fake::pair();
        let report = close(
            &SHORT,
            |_| {},
            || {
                drop(quit);
                let mut p = registry.pending();
                p.push(Pending::thread("mdns", handle));
                p
            },
            panel,
            monitor,
        );
        assert!(report.left.is_empty() && report.released);
        assert_eq!(*log.borrow(), ["monitor closed", "panel restored", "panel kept open"]);
    }

    #[test]
    fn a_panicked_thread_counts_as_stopped() {
        let handle = std::thread::spawn(|| panic!("a worker's panic (expected by the test)"));
        let left = wait(vec![Pending::thread("panics", handle)], Instant::now() + STUBBORN);
        assert!(left.is_empty());
    }
}
