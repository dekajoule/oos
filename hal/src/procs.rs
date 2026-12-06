// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The running processes, as /proc lists them (Linux; on a host without /proc there is no list).

/// The pids in /proc that `pred` accepts; None when /proc cannot be read.
pub fn pids_where(mut pred: impl FnMut(u32) -> bool) -> Option<Vec<u32>> {
    let d = std::fs::read_dir("/proc").ok()?;
    Some(d.flatten().filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok()).filter(|&p| pred(p)).collect())
}

/// The process `pid` has the name `name` (/proc/<pid>/comm).
pub fn comm_is(pid: u32, name: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{}/comm", pid)).is_ok_and(|c| c.trim() == name)
}

/// The start time of process `pid` in clock ticks after boot (/proc/<pid>/stat field 22): with the pid it names one
/// process, a pid used again by another has another start time.
pub fn start_time(pid: u32) -> Option<u64> {
    stat_start_time(&std::fs::read_to_string(format!("/proc/{}/stat", pid)).ok()?)
}

/// Field 22 of a stat line; the name (field 2) may hold spaces and parentheses, so the count starts after its last `)`.
fn stat_start_time(stat: &str) -> Option<u64> {
    stat[stat.rfind(')')? + 1..].split_whitespace().nth(19)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: a field counted from the start of the line (a name with spaces or a `)` moves it)
    #[test]
    fn the_start_time_is_field_22_also_after_an_odd_name() {
        let rest = "S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 4242 20 21";
        assert_eq!(stat_start_time(&format!("77 (oos-watchdog) {}", rest)), Some(4242));
        assert_eq!(stat_start_time(&format!("77 (a) b (c) {}", rest)), Some(4242));
        assert_eq!(stat_start_time("77 (oos-watchdog) S 1 2"), None);
        assert_eq!(stat_start_time("no name"), None);
        assert_eq!(start_time(u32::MAX), None);
    }

    // Break it catches: a filter that drops numbers or lets the other entries (self, sys, ...) through
    #[test]
    fn this_process_is_listed_where_proc_exists() {
        let me = std::process::id();
        if let Some(p) = pids_where(|p| p == me) {
            assert_eq!(p, vec![me]);
        }
        assert!(!comm_is(u32::MAX, "oos-ui"));
    }
}
