// SPDX-License-Identifier: GPL-2.0-or-later

//! Thread placement on a big.LITTLE SoC (fork, docs/fork/perf-plan.md item 6), on by default (ADR 0111): the frame
//! loop (and the GPU helper it starts) on the first big core, the acquisition thread on the second; workers already go
//! to the little cores (`to_little_cores`). Verified on the unit (DHO924S, 2026-12-08): frame loop and GPU helper on
//! cpu4, acquisition on cpu5, step times and gap p95 lower, records/s within ±7 %. `perf.place = off` is the way back
//! to the old shared-big-core placement, not to unrestricted affinity: `main.rs` and `start_gpu` still call
//! `pin_to_big_cores`, so the frame loop and the acquisition thread share both A72 of the RK3399, and the GPU helper
//! goes to every core (`to_all_cores`). Linux only, a no-op elsewhere and on SoCs whose cores are all alike. The xdma
//! interrupt goes to a little core from the rootfs (`oos-irq-place`, `/proc/irq/<n>/smp_affinity`), not from here.

use std::path::Path;

/// What a thread does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// the frame loop and the GPU helper
    Ui,
    /// the acquisition thread (`board::dho::hw`)
    Hw,
}

/// The CPUs of each role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub ui: Vec<usize>,
    pub hw: Vec<usize>,
}

impl Plan {
    /// From (cpu, `cpu_capacity`) pairs: None without two kinds of core.
    pub fn from_capacities(cap: &[(usize, u32)]) -> Option<Plan> {
        let max = cap.iter().map(|x| x.1).max()?;
        let mut big: Vec<usize> = cap.iter().filter(|x| x.1 == max).map(|x| x.0).collect();
        if big.len() == cap.len() {
            return None;
        }
        big.sort_unstable();
        // one big core: the frame loop and the acquisition share it, as without a plan
        let hw = big.get(1).copied().unwrap_or(big[0]);
        Some(Plan { ui: vec![big[0]], hw: vec![hw] })
    }

    pub fn cpus(&self, r: Role) -> &[usize] {
        match r {
            Role::Ui => &self.ui,
            Role::Hw => &self.hw,
        }
    }
}

/// (cpu, capacity) of every CPU under `root` (`/sys/devices/system/cpu`) that has a `cpu_capacity` file.
pub fn capacities(root: &Path) -> Vec<(usize, u32)> {
    (0..64)
        .filter_map(|c| {
            std::fs::read_to_string(root.join(format!("cpu{}/cpu_capacity", c)))
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .map(|v| (c, v))
        })
        .collect()
}

/// The number of little cores (None on a SoC whose cores are all alike, or without `cpu_capacity`): the deposit
/// workers of the batch pipeline, one per little core.
pub fn little_count() -> Option<usize> {
    little_of(&capacities(Path::new("/sys/devices/system/cpu")))
}

fn little_of(cap: &[(usize, u32)]) -> Option<usize> {
    let max = cap.iter().map(|x| x.1).max()?;
    Some(cap.iter().filter(|x| x.1 < max).count()).filter(|&n| n > 0)
}

/// Placement is on unless `perf.place = off` in system.conf (it also keeps the xdma interrupts where they are: rootfs
/// `oos-irq-place`) or OOS_PLACE is empty or 0; OOS_PLACE=1 forces it on.
fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !OFF.get())
}

const OFF: crate::sysconf::Flag = crate::sysconf::Flag { key: "perf.place", env: Some("OOS_PLACE"), on: "off" };

/// The calling thread (and the threads and processes it starts after this) onto the CPUs of `r`, when placement is on.
pub fn place(r: Role) {
    if !enabled() {
        return;
    }
    #[cfg(target_os = "linux")]
    {
        static PLAN: std::sync::OnceLock<Option<Plan>> = std::sync::OnceLock::new();
        let Some(plan) = PLAN.get_or_init(|| Plan::from_capacities(&capacities(Path::new("/sys/devices/system/cpu"))))
        else {
            return;
        };
        let cpus = plan.cpus(r);
        if let Err(e) = crate::system::pin_current_thread(cpus) {
            eprintln!("oos-ui: placement {:?} on {:?}: {}", r, cpus, e);
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = r;
}

/// `perf.fifo = off` in system.conf, or OOS_FIFO=0: the acquisition thread at normal priority (`realtime`).
#[cfg(any(target_os = "linux", test))]
const FIFO_OFF: crate::sysconf::Flag = crate::sysconf::Flag { key: "perf.fifo", env: Some("OOS_FIFO"), on: "off" };

/// The calling thread (the acquisition thread, `board::dho::hw`) at `SCHED_FIFO` priority 1, unless `perf.fifo = off`:
/// no normal thread on its core delays a read-out any more; the threads it starts run at normal priority. Where the
/// kernel refuses, it stays at normal priority, said once. On by default, verified on the unit (DHO924S, 2026-11-25;
/// ADR 0010).
pub fn realtime() {
    #[cfg(target_os = "linux")]
    if !FIFO_OFF.get() {
        if let Err(e) = crate::system::fifo_current_thread(1) {
            eprintln!("oos-ui: SCHED_FIFO for the acquisition thread: {}; normal priority", e);
        }
    }
}

/// The cores with less than the largest `cpu_capacity` (empty on a SoC whose cores are all alike, or without the
/// file): where the background threads go.
#[cfg(target_os = "linux")]
pub fn little_cores() -> Vec<usize> {
    static L: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();
    L.get_or_init(|| {
        let cap: Vec<(usize, u32)> = (0..64)
            .filter_map(|c| {
                std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{}/cpu_capacity", c))
                    .ok()
                    .and_then(|v| v.trim().parse().ok())
                    .map(|v| (c, v))
            })
            .collect();
        let max = cap.iter().map(|x| x.1).max().unwrap_or(0);
        cap.iter().filter(|x| x.1 < max).map(|x| x.0).collect()
    })
    .clone()
}

/// The slower cores of a big.LITTLE SoC (RK3399: 0-3), empty where the cores are all alike.
pub fn little_core_list() -> Vec<usize> {
    #[cfg(target_os = "linux")]
    return little_cores();
    #[cfg(not(target_os = "linux"))]
    Vec::new()
}

/// The calling thread onto `cores` (nothing when it is empty).
pub fn pin_to(cores: &[usize]) {
    #[cfg(target_os = "linux")]
    let _ = crate::system::pin_current_thread(cores);
    #[cfg(not(target_os = "linux"))]
    let _ = cores;
}

/// The calling thread onto the slower cores of a big.LITTLE SoC (RK3399: the four A53), at normal priority: the
/// measurements in the background (`ui::MeasWorker`); the threads it starts after this stay there too.
pub fn to_little_cores() {
    #[cfg(target_os = "linux")]
    let _ = crate::system::pin_current_thread(&little_cores());
}

/// Every core that says its `cpu_capacity` (RK3399: 0-5), empty without the files.
#[cfg(target_os = "linux")]
pub fn all_cores() -> Vec<usize> {
    (0..64)
        .filter(|c| std::path::Path::new(&format!("/sys/devices/system/cpu/cpu{}/cpu_capacity", c)).exists())
        .collect()
}

/// Process `pid`, started by a thread on the fast cores, onto every core: the GPU helper (`gpu::Gpu::start`), only with
/// `perf.place = off`; by default placement keeps it with the frame loop on the first big core. On the two A72 only
/// it waited behind the frame loop and the acquisition thread (`realtime`) and the frame loop waited for it in turn;
/// anywhere the kernel finds room it is done in time. Verified on the unit (DHO924S, 2026-11-26): Average at 4
/// channels 1 us/div, the screen's drawing and showing 8.2 -> 4.7 ms, waveforms a second +10 %; 4 channels Normal
/// unchanged.
#[cfg(target_os = "linux")]
pub fn to_all_cores(pid: libc::pid_t) {
    if !enabled() {
        let _ = crate::system::pin_thread(pid, &all_cores());
    }
}

/// The calling thread onto the fastest cores (RK3399: the two A72), and the processes it starts after this with it,
/// whatever `perf.place` says: by default `place` then narrows it to one big core; with `perf.place = off` this
/// shared-big-core mask is what stays, and the GPU helper goes to every core (`to_all_cores`). System > Graphics =
/// GPU: the frame loop compares and sends the layers there (on an A53 a frame's compare took three times as long).
#[cfg(target_os = "linux")]
pub fn pin_to_big_cores() {
    let little = little_cores();
    let big: Vec<usize> = all_cores().into_iter().filter(|c| !little.contains(c)).collect();
    if big.is_empty() || little.is_empty() {
        return;
    }
    let _ = crate::system::pin_current_thread(&big);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_is_on_without_a_setting_and_off_with_one() {
        let on = |env: Option<&str>, conf: &str| !OFF.of(env, conf);
        assert!(on(None, ""), "default on");
        assert!(on(None, "perf.place = on\n"), "the old value stays on");
        assert!(!on(None, "perf.place = off  # way back\n"));
        assert!(!on(Some("0"), ""));
        assert!(!on(Some(""), ""));
        assert!(on(Some("1"), "perf.place = off\n"), "the environment variable wins");
    }

    #[test]
    fn the_switch_reads_both_files() {
        OFF.check_both_files();
        FIFO_OFF.check_both_files();
    }

    fn fake_sysfs(cap: &[(usize, u32)]) -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "oos-place-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        for &(c, v) in cap {
            let d = root.join(format!("cpu{}", c));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("cpu_capacity"), format!("{}\n", v)).unwrap();
        }
        // a directory without the file (cpufreq, cpuidle) is no CPU
        std::fs::create_dir_all(root.join("cpufreq")).unwrap();
        root
    }

    // Break it catches: the acquisition thread on the frame loop's core, a plan on a SoC whose cores are all alike,
    // big and little swapped.
    #[test]
    fn rk3399_frame_loop_and_acquisition_get_one_a72_each() {
        let root = fake_sysfs(&[(0, 485), (1, 485), (2, 485), (3, 485), (4, 1024), (5, 1024)]);
        let p = Plan::from_capacities(&capacities(&root)).unwrap();
        assert_eq!((p.cpus(Role::Ui), p.cpus(Role::Hw)), (&[4][..], &[5][..]));
        assert_eq!(little_of(&capacities(&root)), Some(4));
        std::fs::remove_dir_all(&root).unwrap();
        // all alike, or no capacity files: nothing to place
        let root = fake_sysfs(&[(0, 1024), (1, 1024), (2, 1024), (3, 1024)]);
        assert_eq!(Plan::from_capacities(&capacities(&root)), None);
        assert_eq!(little_of(&capacities(&root)), None);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(Plan::from_capacities(&[]), None);
        // one big core: the frame loop and the acquisition share it; the order of the files does not matter
        let p = Plan::from_capacities(&[(3, 1024), (2, 400), (0, 400), (1, 400)]).unwrap();
        assert_eq!((p.ui.clone(), p.hw.clone()), (vec![3], vec![3]));
    }
}
