// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The boot card's bus timing as System > System info and `:SYSTem:CARD?` show it (docs/boot.md, "The boot card's bus
//! timing"): the SD host on the board's card controller (`Target::card_controller`), its `ios` file in debugfs, else
//! the kernel log, and its device tree node. Read when asked, nothing at the start; the texts are parsed by
//! `oos_hal::bootcard`. On a computer there is no such host: everything is unknown and no command runs.

use oos_hal::bootcard::{self, Report, Source};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

const HOSTS: &str = "/sys/class/mmc_host";
const DEBUGFS: &str = "/sys/kernel/debug";

/// The boot card now. The `ios` file is read on every call, and only when debugfs is already mounted (the file is
/// there): nothing is mounted. Otherwise the kernel log answers, read at most once per run of the program.
pub fn report() -> Report {
    static LOG: OnceLock<Option<String>> = OnceLock::new();
    // only the lines of cards added and removed are kept, not the whole log
    let log = || {
        LOG.get_or_init(|| {
            let out = Command::new("dmesg").stderr(Stdio::null()).output().ok()?;
            let text = String::from_utf8_lossy(&out.stdout);
            Some(text.lines().filter(|l| bootcard::log_card_line(l)).collect::<Vec<_>>().join("\n"))
        })
        .clone()
    };
    read(Path::new(HOSTS), Path::new(DEBUGFS), oos_hal::target::ACTIVE.card_controller, log)
}

/// The host whose device is on `controller` (`.../fe320000.mmc/mmc_host/mmc0`): its name and its entry in `hosts`.
fn host(hosts: &Path, controller: &str) -> Option<(String, PathBuf)> {
    std::fs::read_dir(hosts).ok()?.flatten().find_map(|e| {
        let real = std::fs::canonicalize(e.path()).ok()?;
        let on = real.components().any(|c| {
            let c = c.as_os_str().to_string_lossy();
            c.strip_prefix(controller).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        });
        on.then(|| (e.file_name().to_string_lossy().into_owned(), e.path()))
    })
}

fn read(hosts: &Path, debugfs: &Path, controller: &str, log: impl FnOnce() -> Option<String>) -> Report {
    let Some((name, entry)) = host(hosts, controller) else { return Report::UNKNOWN };
    let node = entry.join("device/of_node");
    let max = node.is_dir().then(|| bootcard::dt_max(|p| node.join(p).exists()));
    // `ios` is the state now: once it can be read, a timing it does not name is unknown, not the log's older card.
    // Without a mounted debugfs the file is not there and the read fails: the kernel log answers
    if let Ok(ios) = std::fs::read_to_string(debugfs.join(&name).join("ios")) {
        let (timing, clock) = (bootcard::ios_timing(&ios), bootcard::ios_clock(&ios));
        return Report { timing, clock, max, source: Source::Ios };
    }
    match log().and_then(|l| bootcard::log_timing(&l, &name)) {
        Some(t) => Report { timing: Some(t), clock: None, max, source: Source::Log },
        None => Report { max, ..Report::UNKNOWN },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: the eMMC host taken for the card's, the log read although `ios` could be read (also when it
    // names no timing), the log not asked when debugfs is not mounted (no `ios` file)
    #[test]
    fn the_card_host_is_found_and_read() {
        let root = crate::testkit::Scratch::new("bootcard");
        let dev = |c: &str| root.join(format!("platform/{c}/mmc_host"));
        let (hosts, debugfs) = (root.join("mmc_host"), root.join("debug"));
        for (n, c) in [("mmc0", "fe320000.mmc"), ("mmc1", "fe330000.mmc")] {
            std::fs::create_dir_all(dev(c).join(n)).unwrap();
            std::fs::create_dir_all(&hosts).unwrap();
            std::os::unix::fs::symlink(dev(c).join(n), hosts.join(n)).unwrap();
            std::os::unix::fs::symlink(root.join(format!("platform/{c}")), dev(c).join(n).join("device")).unwrap();
            std::fs::create_dir_all(root.join(format!("platform/{c}/of_node"))).unwrap();
        }
        std::fs::write(root.join("platform/fe320000.mmc/of_node/cap-sd-highspeed"), "").unwrap();
        std::fs::create_dir_all(debugfs.join("mmc0")).unwrap();
        std::fs::write(debugfs.join("mmc0/ios"), "clock:\t\t50000000 Hz\ntiming spec:\t2 (sd high-speed)\n").unwrap();
        let r = read(&hosts, &debugfs, "fe320000", || panic!("log read"));
        assert_eq!(r.answer(), "HS,50000000,HS,IOS");
        // a timing `ios` does not name is unknown, the log is not asked
        std::fs::write(debugfs.join("mmc0/ios"), "clock:\t\t50000000 Hz\ntiming spec:\t13 (new)\n").unwrap();
        assert_eq!(read(&hosts, &debugfs, "fe320000", || panic!("log read")).answer(), "UNKN,50000000,HS,IOS");
        // debugfs not mounted: its mount point is empty
        std::fs::remove_dir_all(&debugfs).unwrap();
        std::fs::create_dir_all(&debugfs).unwrap();
        let log =
            || Some("mmc1: new HS200 MMC card at address 0001\nmmc0: new high speed SDHC card at address 1".into());
        assert_eq!(read(&hosts, &debugfs, "fe320000", log).answer(), "HS,0,HS,LOG");
        assert_eq!(read(&hosts, &debugfs, "fe320000", || None).answer(), "UNKN,0,HS,NONE");
        assert_eq!(read(&hosts, &debugfs, "fe32", || None), Report::UNKNOWN);
    }
}
