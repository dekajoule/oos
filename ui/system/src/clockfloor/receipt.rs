// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Atomic storage for clock minima that must survive a process restart.

use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use oos_hal::fsutil::{write_atomic, Opts};

type Entries = Vec<(PathBuf, u64)>;

pub(super) fn path(root: &Path) -> PathBuf {
    if root == Path::new("/sys") {
        PathBuf::from("/tmp/oos-clockfloor")
    } else {
        root.join("oos-clockfloor")
    }
}

pub(super) fn load(file: &Path, root: &Path) -> io::Result<Entries> {
    let text = match std::fs::read_to_string(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let invalid = || io::Error::new(ErrorKind::InvalidData, "invalid clock receipt");
    if text.is_empty() || !text.ends_with('\n') {
        return Err(invalid());
    }
    let mut entries = Vec::new();
    for line in text.lines() {
        let (name, value) = line.split_once('\t').ok_or_else(invalid)?;
        let parts: Vec<_> = name.split('/').collect();
        match parts.as_slice() {
            ["devices", "system", "cpu", cpu, "cpufreq", "scaling_min_freq"]
                if cpu.strip_prefix("cpu").is_some_and(|id| id.parse::<usize>().is_ok()) => {}
            ["class", "devfreq", device, "min_freq"] if device.ends_with(".gpu") => {}
            _ => return Err(invalid()),
        }
        let path = root.join(name);
        if entries.iter().any(|(p, _)| *p == path) {
            return Err(invalid());
        }
        entries.push((path, value.parse().map_err(|_| invalid())?));
    }
    Ok(entries)
}

pub(super) fn store(file: &Path, root: &Path, entries: &[(PathBuf, u64)]) -> io::Result<()> {
    if entries.is_empty() {
        return match std::fs::remove_file(file) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    let mut text = Vec::new();
    for (path, value) in entries {
        let name = path
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .filter(|s| !s.contains(['\n', '\r', '\t']))
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "invalid clock path"))?;
        writeln!(text, "{name}\t{value}")?;
    }
    write_atomic(file, &text, &Opts { mode: Some(0o600), ..Default::default() })
}
