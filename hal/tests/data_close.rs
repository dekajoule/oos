// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The card's clean state before the power goes or another kernel starts (`oos_hal::fsutil::DATA_CLOSE`): the helper
//! unmounts the USB stick before it makes /oos read only, and every way out of the running system uses it.
//! Break it catches: a power-off, restart, kexec or shutdown path that only syncs, or a helper that makes /oos read
//! only while the stick still waits for its writes.

use std::path::{Path, PathBuf};

fn top() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(top().join(rel)).unwrap_or_else(|e| panic!("{}: {}", rel, e))
}

#[test]
fn the_stick_goes_before_the_data_partition_is_made_read_only() {
    let rel = format!("rootfs/initramfs{}", oos_hal::fsutil::DATA_CLOSE);
    let s = read(&rel);
    let at = |what: &str| s.find(what).unwrap_or_else(|| panic!("{}: no {:?}", rel, what));
    assert!(at("umount $USB") < at("remount,ro $DATA"), "{}: the stick is unmounted first", rel);
    assert!(at("sync") < at("remount,ro $DATA"), "{}: synced before read only", rel);
    for step in ["timeout 1 umount", "timeout 3 sync", "timeout 3 mount -o remount,ro", "timeout 3 mount -o remount,rw"]
    {
        assert!(s.contains(step), "{}: every step has a time limit ({:?})", rel, step);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(top().join(&rel)).unwrap().permissions().mode();
        assert!(mode & 0o111 != 0, "{}: executable", rel);
    }
}

#[test]
fn every_way_out_of_the_system_closes_the_data_partition() {
    let shutdown = read("rootfs/initramfs/etc/inittab");
    let line = format!("::shutdown:{} close", oos_hal::fsutil::DATA_CLOSE);
    assert!(shutdown.lines().any(|l| l == line), "inittab: {:?}", line);
    for (rel, before) in [("ui/src/main.rs", "PanelCmd::PowerOff"), ("fpgad/src/bin/oos-update.rs", "kexec::start(")] {
        let s = read(rel);
        let close = s.find("data_close(\"close\")").unwrap_or_else(|| panic!("{}: no data_close(\"close\")", rel));
        let after = s[close..].find(before).unwrap_or_else(|| panic!("{}: {:?} after the close", rel, before));
        assert!(after > 0, "{}", rel);
        assert!(s.contains("data_close(\"reopen\")"), "{}: the way back when the power or the kexec did not come", rel);
    }
}

// Break it catches: a kexec start whose last ping of the hardware watchdog comes before the data partition's close
// (up to 7 s older at the jump) or outside the jump, where it would precede the jump's own sync (`kexec::jump` runs
// sync, the ping, reboot in that order, `kexec::watchdog::run` the close before the jump; their unit tests keep that)
// (docs/update.md, "Kexec payload and watchdog margin")
#[test]
fn the_watchdog_is_pinged_after_the_close_and_right_before_the_jump() {
    let rel = "fpgad/src/bin/oos-update.rs";
    let s = read(rel);
    let close = s.find("data_close(\"close\")").unwrap_or_else(|| panic!("{}: no close", rel));
    let jump =
        close + s[close..].find("kexec::start(last)").unwrap_or_else(|| panic!("{}: no jump with the ping", rel));
    assert!(!s[close..jump].contains("ping("), "{}: no ping outside the jump after the close", rel);
    assert!(s[..close].contains("watchdog::run("), "{}: the device is taken before the close", rel);
}

// Break it catches: the jump marker of the kexec evidence in the step after the checkpoint ping (/oos writable no
// longer, or the close's 7 s between the last two pings spent on two fsyncs), or one whose failure ends the step and
// so the jump (a `?`, a `return`, an `unwrap`, `expect` or `panic` anywhere after the board's own result: with /oos
// not mounted there is no evidence, and that must not matter) (docs/update.md, "Kexec evidence")
#[test]
fn the_jump_marker_is_written_before_the_ping_and_cannot_stop_the_jump() {
    let rel = "fpgad/src/bin/oos-update.rs";
    let s = read(rel);
    let close = s.find("data_close(\"close\")").unwrap_or_else(|| panic!("{}: no close", rel));
    let step = s.find("fn board(&mut self)").unwrap_or_else(|| panic!("{}: no board step", rel));
    assert!(step < close, "{}: the board step comes before the close", rel);
    let body = &s[step..];
    let body = &body[..body.find("\n    }\n").unwrap_or_else(|| panic!("{}: board step without an end", rel))];
    let after = &body[body.find("board_quiesce()").unwrap_or_else(|| panic!("{}: no teardown", rel))..];
    let marker = after.find("evidence::stamp()").unwrap_or_else(|| panic!("{}: no jump marker in the board step", rel));
    let after = &after[after.find('\n').unwrap_or(0)..];
    assert!(marker > 0);
    for bad in ["?", "return", "unwrap", "expect(", "panic", "unreachable"] {
        assert!(!after.contains(bad), "{}: {:?} after the teardown: {}", rel, bad, after);
    }
}

// Break it catches: a close whose time limits together reach the watchdog's timeout, so a kexec start with the
// watchdog taken over (no keepalive between its checkpoints) could be reset while the card is still closing
// (docs/update.md, "Kexec payload and watchdog margin": at most 7 s between the last two pings)
#[test]
fn the_close_takes_far_less_than_the_watchdog_timeout() {
    let rel = format!("rootfs/initramfs{}", oos_hal::fsutil::DATA_CLOSE);
    let s = read(&rel);
    let close = &s[s.find("\nclose)").unwrap_or_else(|| panic!("{}: no close branch", rel))..];
    let close = &close[..close.find(";;").unwrap_or_else(|| panic!("{}: close branch without an end", rel))];
    let limits: Vec<u32> = close
        .split("timeout ")
        .skip(1)
        .map(|t| t.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{}: {:?}", rel, t)))
        .collect();
    assert_eq!(limits.len(), 3, "{}: stick, sync and remount each have a time limit", rel);
    let total: u32 = limits.iter().sum();
    assert!(total <= 7, "{}: the close takes at most {} s, docs/update.md says 7 s", rel, total);
    let kicker = read("rootfs/initramfs/bin/oos-watchdog");
    assert!(kicker.contains("watchdog -F -T 30 "), "oos-watchdog: the watchdog's timeout is 30 s");
    assert!(total < 30, "{}: below the watchdog's timeout", rel);
}
