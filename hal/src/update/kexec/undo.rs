// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The way back from a kexec start that did not jump (docs/update.md, "Trial start by kexec"): every step is tried in
//! its order, also after one before it failed, each failure is reported with the step's name as it happens, and the
//! way back as a whole fails naming every step that failed. One failure that ended the way back would leave the steps
//! after it undone (a network link down, oos-ui not started again); one that was dropped would leave nothing to read
//! about why the scope did not come back as it was.

/// One step of the way back: its name in the report, and what it does.
pub struct Step<'a> {
    name: String,
    run: Box<dyn FnOnce() -> Result<(), String> + 'a>,
}

/// A step named `name` that runs `run`.
pub fn step<'a>(name: impl Into<String>, run: impl FnOnce() -> Result<(), String> + 'a) -> Step<'a> {
    Step { name: name.into(), run: Box::new(run) }
}

/// Runs every step in order. `report` gets each failure when it happens, as `undo NAME: ERROR`; Err names every step
/// that failed, in order, as `#N NAME: ERROR` with N the step's place in the list from 1 (steps of one name stay
/// apart, and the error of each is kept).
pub fn run(steps: Vec<Step<'_>>, mut report: impl FnMut(&str)) -> Result<(), String> {
    let mut failed = Vec::new();
    for (i, s) in steps.into_iter().enumerate() {
        if let Err(e) = (s.run)() {
            report(&format!("undo {}: {}", s.name, e));
            failed.push(format!("#{} {}: {}", i + 1, s.name, e));
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    Err(format!("undo failed in {} of its steps: {}", failed.len(), failed.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    // Break it catches: a way back that stops at the first failure (the steps after it never run), one that drops
    // a failure (no report, or Ok), or reports out of the steps' order (the real list: oos-update's undo_tests.rs)
    #[test]
    fn every_step_runs_and_every_failure_is_reported_in_order() {
        let ran = RefCell::new(Vec::new());
        let ran = &ran;
        let steps = ["a", "b", "c", "d"]
            .into_iter()
            .map(|n| {
                step(n, move || {
                    ran.borrow_mut().push(n);
                    if n == "b" || n == "d" {
                        Err(format!("{} broke", n))
                    } else {
                        Ok(())
                    }
                })
            })
            .collect();
        let mut reports = Vec::new();
        let back = run(steps, |l| reports.push(l.to_string()));
        assert_eq!(*ran.borrow(), ["a", "b", "c", "d"]);
        assert_eq!(reports, ["undo b: b broke", "undo d: d broke"]);
        assert_eq!(back, Err("undo failed in 2 of its steps: #2 b: b broke; #4 d: d broke".to_string()));
        assert_eq!(run(vec![step("a", || Ok(()))], |_| panic!("nothing failed")), Ok(()));
    }
}
