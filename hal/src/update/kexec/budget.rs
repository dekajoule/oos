// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Payload bound of a kexec start (docs/update.md, "Kexec payload and watchdog margin"). The ceiling is a growth guard
//! a little above the payload the watchdog margin was measured with, not a measured maximum; the tests pin it to that
//! documented evidence. That timeline was reported by a fork, not verified here; it is inferred to be of a load with
//! purgatory's digest skipped, as `kexec::tool_args` does.

/// Do not raise without a new unit measurement, including purgatory and shutdown.
pub const MAX_PAYLOAD: usize = 90 << 20;

/// Kernel file, complete initrd and supplied DTB in bytes; an arithmetic overflow is refused.
pub fn payload(kernel: usize, initrd: usize, tree: usize) -> Result<usize, String> {
    kernel.checked_add(initrd).and_then(|n| n.checked_add(tree)).ok_or_else(|| "kexec payload overflows".to_string())
}

/// A payload of `n` bytes against the ceiling. `bounded`: a handoff that can stay below it refuses a larger payload;
/// otherwise a payload above it is a warning to report (today's whole-package handoff of a full image is about at the
/// ceiling, and refusing it would refuse installs that work).
pub fn judge(n: usize, bounded: bool) -> Result<Option<String>, String> {
    match (n > MAX_PAYLOAD, bounded) {
        (false, _) => Ok(None),
        (true, true) => Err(format!(
            "kexec payload {} bytes exceeds the {} byte ceiling: remeasure the watchdog margin before raising it",
            n, MAX_PAYLOAD
        )),
        (true, false) => Ok(Some(format!(
            "warning: kexec payload {} bytes is above the {} byte growth guard; the watchdog margin was measured below it",
            n, MAX_PAYLOAD
        ))),
    }
}

/// Both native loaders pass this guard before creating files or invoking kexec: an overflow is refused there, the
/// ceiling is the caller's (`judge`). The callback is fakeable on a host.
pub fn load<T>(
    kernel: usize,
    initrd: usize,
    tree: usize,
    run: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    payload(kernel, initrd, tree)?;
    run()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The documented evidence (docs/update.md), pinned here so a change of it shows as a failing rule, not as a
    // silently larger ceiling: seconds from last ping to jump, jump to first message, then userspace watchdog open.
    const MEASURED_GAP_S: [f64; 3] = [PING_AGE_S, 7.7, 5.13];
    // The age of the last ping at the jump: oos-update pings last of all, after the jump's final sync and right before
    // reboot(KEXEC) (`kexec::jump`), which takes far less than this; the kicker's own period would be the age without
    // that ping.
    const PING_AGE_S: f64 = 1.0;
    const KICKER_PERIOD_S: f64 = 5.0;
    const WATCHDOG_PERIOD_S: f64 = 21.5;
    const MIN_MARGIN_S: f64 = 5.0;

    /// A measured timeline keeps the margin, the age of the last ping and every interval before takeover included.
    fn margin_ok(gap: [f64; 3], period: f64) -> bool {
        period.is_finite()
            && gap.iter().all(|s| s.is_finite() && *s >= 0.0)
            && gap.iter().sum::<f64>() + MIN_MARGIN_S <= period
    }

    #[test]
    fn boundary_overflow_and_fake_loader() {
        assert_eq!(payload(27_159_040, 57_611_256, 94_618), Ok(84_864_914));
        assert_eq!(load(1, MAX_PAYLOAD - 2, 1, || Ok("loaded")), Ok("loaded"));
        assert_eq!(load(1, MAX_PAYLOAD, 1, || Ok("loaded")), Ok("loaded"), "the ceiling is the caller's");
        assert!(load::<()>(usize::MAX, 1, 0, || panic!("must refuse before loading")).is_err());
        assert!(payload(usize::MAX, 1, 0).is_err());
        assert!(payload(1, usize::MAX - 1, 1).is_err());
        assert_eq!(load(1, 2, 3, || Err::<(), _>("fake kexec failed".into())), Err("fake kexec failed".into()));
    }

    // Break it catches: a whole-package handoff above the ceiling refused (v0.2.3's package of 47,010,137 bytes makes
    // a payload of about 94 MB: every such install by kexec would need --no-kexec), or a bounded one let through
    #[test]
    fn the_ceiling_refuses_only_a_bounded_handoff() {
        assert_eq!(judge(MAX_PAYLOAD, true), Ok(None));
        assert_eq!(judge(MAX_PAYLOAD, false), Ok(None));
        assert!(judge(MAX_PAYLOAD + 1, true).is_err());
        assert!(judge(94_632_808, false).unwrap().is_some_and(|w| w.starts_with("warning: ")));
    }

    #[test]
    fn evidence_keeps_five_seconds_in_reserve() {
        // the margin was measured at this payload: the ceiling is a guard just above it, not a measured maximum, so
        // raising it far beyond the evidence fails the build (94,371,840 is 5.9 % above 89.1 MB)
        const MEASURED_PAYLOAD: usize = 89_100_000;
        const _: () = assert!(MEASURED_PAYLOAD <= MAX_PAYLOAD && MAX_PAYLOAD <= MEASURED_PAYLOAD / 100 * 106);
        assert!(margin_ok(MEASURED_GAP_S, WATCHDOG_PERIOD_S));
        assert!(margin_ok([1.0, 10.0, 5.5], WATCHDOG_PERIOD_S));
        assert!(!margin_ok([1.0, 10.0, 5.51], WATCHDOG_PERIOD_S));
        for gap in [[-1.0, 0.0, 0.0], [f64::NAN, 0.0, 0.0], [0.0, f64::INFINITY, 0.0]] {
            assert!(!margin_ok(gap, WATCHDOG_PERIOD_S));
        }
        assert!(!margin_ok(MEASURED_GAP_S, f64::INFINITY));
    }

    // Break it catches: a kexec start that leaves the last ping to the kicker (5 + 7.7 + 5.13 + 5 = 22.83 s > 21.5 s),
    // so the updater's own ping right before the jump is required, not optional
    #[test]
    fn the_ping_age_needs_the_handoff_ping() {
        let gap = |age: f64| [age, MEASURED_GAP_S[1], MEASURED_GAP_S[2]];
        assert!(margin_ok(gap(PING_AGE_S), WATCHDOG_PERIOD_S));
        assert!(!margin_ok(gap(KICKER_PERIOD_S), WATCHDOG_PERIOD_S));
        // the largest age that keeps the margin is 21.5 - 5 - 7.7 - 5.13 = 3.67 s
        assert!(margin_ok(gap(3.66), WATCHDOG_PERIOD_S));
        assert!(!margin_ok(gap(3.68), WATCHDOG_PERIOD_S));
    }
}
