// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The error of the way back from a kexec start that did not jump lists every failed step, each at its place in the
//! list and with its own error, the first failure first.

use oos_hal::update::kexec::undo::{run, step};

// Break it catches: an error that names only the failed steps and drops the error of each, one that stops at the first
// failure, or one without the place of each step, in which the two failed steps named `link up` cannot be told apart
#[test]
fn every_failed_step_is_listed_at_its_place_with_its_error() {
    let steps = vec![
        step("link up", || Err("first".to_string())),
        step("unload", || Ok(())),
        step("link up", || Err("second".to_string())),
        step("start oos-ui-loop", || Err("third".to_string())),
    ];
    let mut reports = Vec::new();
    let back = run(steps, |l| reports.push(l.to_string()));
    assert_eq!(reports, ["undo link up: first", "undo link up: second", "undo start oos-ui-loop: third"]);
    assert_eq!(
        back,
        Err("undo failed in 3 of its steps: #1 link up: first; #3 link up: second; #4 start oos-ui-loop: third"
            .to_string())
    );
}
