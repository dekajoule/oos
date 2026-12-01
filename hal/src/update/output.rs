// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Best effort progress output, independent of an update's result.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

static CLOSED: AtomicBool = AtomicBool::new(false);

fn line(w: &mut dyn Write, closed: &AtomicBool, args: std::fmt::Arguments) -> io::Result<()> {
    if closed.load(Ordering::Relaxed) {
        return Ok(());
    }
    let result = w.write_fmt(args).and_then(|_| w.write_all(b"\n"));
    if result.is_err() {
        closed.store(true, Ordering::Relaxed);
    }
    result
}

pub fn stdout(args: std::fmt::Arguments) {
    if let Err(e) = line(&mut io::stdout().lock(), &CLOSED, args) {
        if e.kind() != io::ErrorKind::BrokenPipe {
            stderr(format_args!("oos-update: stdout: {} (further output dropped)", e));
        }
    }
}

pub fn stderr(args: std::fmt::Arguments) {
    let _ = writeln!(io::stderr().lock(), "{}", args);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fails {
        kind: io::ErrorKind,
        calls: usize,
        remaining: usize,
    }
    impl Write for Fails {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.calls += 1;
            if self.remaining == 0 {
                return Err(self.kind.into());
            }
            let n = b.len().min(self.remaining);
            self.remaining -= n;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn closed_progress_does_not_interrupt_later_update_steps() {
        for kind in [io::ErrorKind::BrokenPipe, io::ErrorKind::Other, io::ErrorKind::WriteZero] {
            for remaining in [0, 2, 5] {
                let closed = AtomicBool::new(false);
                let mut w = Fails { kind, calls: 0, remaining };
                let mut steps = Vec::new();
                for step in ["stage", "write", "verify", "arm", "cleanup"] {
                    steps.push(step);
                    let _ = line(&mut w, &closed, format_args!("{}", step));
                    if closed.load(Ordering::Relaxed) {
                        let calls = w.calls;
                        line(&mut w, &closed, format_args!("ignored")).unwrap();
                        assert_eq!(calls, w.calls);
                    }
                }
                assert_eq!(steps, ["stage", "write", "verify", "arm", "cleanup"]);
                assert!(closed.load(Ordering::Relaxed));
            }
        }
    }

    #[test]
    fn progress_keeps_its_line_format() {
        let mut out = Vec::new();
        line(&mut out, &AtomicBool::new(false), format_args!("write {}", 42)).unwrap();
        assert_eq!(out, b"write 42\n");
    }
}
