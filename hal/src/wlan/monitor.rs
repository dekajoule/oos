// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! A continuously drained event socket, with attachment renewal and recovery after a supplicant restart (docs/wlan.md).

use super::Ctrl;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_secs(2);

struct Renewal {
    due: Instant,
    pending: bool,
}

impl Renewal {
    fn new(now: Instant) -> Self {
        Self { due: now + QUIET, pending: false }
    }

    fn received(&mut self, now: Instant) {
        *self = Self::new(now);
    }

    fn sent(&mut self, now: Instant, failed: bool) {
        self.pending = true;
        self.due = if failed { now } else { now + QUIET };
    }
}

/// An attached event connection that renews ATTACH after a quiet interval. PING cannot detect a detached monitor:
/// the command socket answers PONG even after dropping its event subscription. ATTACH is idempotent in hostap.
/// A supplicant restart also replaces its socket, so recovery opens a fresh connection.
pub struct Monitor {
    path: PathBuf,
    c: Ctrl,
    renewal: Renewal,
    /// Number of fresh connections after the first attachment. Events may have been lost before each recovery.
    pub reattached: u32,
}

impl Monitor {
    pub fn attach(path: &Path) -> io::Result<Self> {
        Ok(Self { path: path.into(), c: Ctrl::attach(path)?, renewal: Renewal::new(Instant::now()), reattached: 0 })
    }

    /// The next event, or None at `until`. The renewal deadline persists across short calls by a background reader.
    pub fn next(&mut self, until: Instant) -> Option<String> {
        loop {
            let now = Instant::now();
            if now >= until {
                return None;
            }
            if now >= self.renewal.due {
                if self.renewal.pending {
                    if let Ok(c) = Ctrl::attach(&self.path) {
                        self.c = c;
                        self.reattached += 1;
                        self.renewal.received(Instant::now());
                    } else {
                        self.renewal.sent(Instant::now(), false);
                    }
                } else {
                    let failed = self.c.send_only("ATTACH").is_err();
                    self.renewal.sent(Instant::now(), failed);
                }
            }
            let deadline = until.min(self.renewal.due);
            match self.c.event(deadline) {
                Some(l) => {
                    self.renewal.received(Instant::now());
                    if !matches!(l.trim(), "OK" | "PONG") {
                        return Some(l);
                    }
                }
                None => {
                    // A dead socket can fail immediately. Keep retries paced without spinning on recv errors.
                    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renewal_retains_its_deadline_and_an_event_resets_it() {
        let t = Instant::now();
        let mut r = Renewal::new(t);
        assert_eq!(r.due, t + QUIET);
        assert!(!r.pending);
        r.sent(t + QUIET, false);
        assert_eq!(r.due, t + 2 * QUIET);
        assert!(r.pending);
        r.received(t + QUIET + Duration::from_millis(3));
        assert!(!r.pending);
        assert_eq!(r.due, t + 2 * QUIET + Duration::from_millis(3));
        r.sent(t + 3 * QUIET, true);
        assert!(r.pending);
        assert_eq!(r.due, t + 3 * QUIET);
    }

    #[test]
    fn a_dropped_subscription_is_renewed_on_the_same_socket() {
        let _control = super::super::tests::CONTROL.lock().unwrap();
        use std::os::unix::net::UnixDatagram;
        let path = std::env::temp_dir().join(format!("oos-renew-{}.sock", std::process::id()));
        let server = UnixDatagram::bind(&path).unwrap();
        let reader = std::thread::spawn(move || {
            let mut b = [0; 64];
            let mut peer = None;
            for n in 0..2 {
                let (len, from) = server.recv_from(&mut b).unwrap();
                assert_eq!(&b[..len], b"ATTACH");
                let from = from.as_pathname().unwrap();
                if let Some(first) = &peer {
                    assert_eq!(first, from);
                }
                peer = Some(from.to_path_buf());
                server.send_to(b"OK\n", from).unwrap();
                if n == 1 {
                    server.send_to(b"<3>CTRL-EVENT-SCAN-RESULTS", from).unwrap();
                }
            }
        });
        let mut mon = Monitor::attach(&path).unwrap();
        // Inject the deadline instead of waiting for a quiet spell.
        mon.renewal.due = Instant::now();
        assert_eq!(mon.next(Instant::now() + Duration::from_secs(30)).as_deref(), Some("CTRL-EVENT-SCAN-RESULTS"));
        assert_eq!(mon.reattached, 0);
        reader.join().unwrap();
        drop(mon);
        std::fs::remove_file(path).unwrap();
    }
}
