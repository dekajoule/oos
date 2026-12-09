// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Clock floors (cpufreq and devfreq minimum clocks). The governors raise a clock only after they saw the load, and a
//! record's work comes in short bursts: the first frames after RUN, and each burst after a quiet spell, ran at the
//! lowest steps. While the hardware acquisition runs, the big cores' `scaling_min_freq` is at least `CPU_RUN_KHZ` and
//! the GPU's devfreq `min_freq` at least `GPU_RUN_HZ`; on STOP and when oos-ui ends, each minimum goes back to the
//! value it had before. `perf.clocks = off` in system.conf (or OOS_CLOCKS=0) leaves them alone; on by default,
//! verified on the unit (DHO924S, 2026-11-25; ADR 0010). While the GPU helper runs the GPU's floor is `GPU_HELPER_HZ`
//! (`gpu.rs`), with or without the switch. Each floor is the lowest step of the device's table at or above it (the
//! highest step where the table has none), never below the minimum already set. A tmpfs receipt keeps the prior
//! minimum across a process restart. RUN reports when it retains a live minimum above its floor and a receipt
//! still holds the value to restore (the `oos-ui: clock floor:` line on stderr, CPU values in kHz and GPU in Hz).
//! The notice can repeat when reconciling a changed request or retrying after an error.
//! Restart recovery is not yet verified on hardware.
//! Thermal limits still win: the kernel caps a minimum above the maximum the cooling leaves. A floor counts as set
//! only when its minimum reads back as written; a capped one is said once and written again a second later.

mod receipt;

use std::path::{Path, PathBuf};

/// The big cores' lowest clock while the acquisition runs, kHz (RK3399: the A72 step at 1.416 GHz).
pub const CPU_RUN_KHZ: u64 = 1_416_000;
/// The GPU's lowest clock while the acquisition runs, Hz.
pub const GPU_RUN_HZ: u64 = 600_000_000;
/// The GPU's lowest clock while the helper runs, Hz: the load governor sees only the short work of each frame and
/// stays at the lowest step (200 MHz, an 8 ms frame); 400 MHz runs at the same voltage (rk3399-opp.dtsi), in 4 ms.
pub const GPU_HELPER_HZ: u64 = 400_000_000;

/// What the floors are for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Want {
    /// the hardware acquisition runs and `perf.clocks` is not off
    pub running: bool,
    /// the GPU helper runs
    pub gpu_helper: bool,
}

/// The minimums this module raised, with the values they had before.
#[derive(Debug, Default)]
pub struct Floors {
    saved: Vec<(PathBuf, u64)>,
}

/// One clock: its minimum file, its table of steps, the floor wanted.
struct Clock {
    min: PathBuf,
    steps: Vec<u64>,
    floor: Option<u64>,
}

fn number(p: &Path) -> Option<u64> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

/// The clocks under `root` (`/sys`) with the floors of `want`: the cpufreq policy of the first big core (two kinds of
/// core, `cpu_capacity`), every devfreq device whose name ends in `.gpu`.
fn clocks(root: &Path, want: Want) -> Vec<Clock> {
    let mut out = Vec::new();
    let cpu = root.join("devices/system/cpu");
    let cap = crate::placement::capacities(&cpu);
    let max = cap.iter().map(|x| x.1).max();
    if let Some(&(big, _)) =
        cap.iter().filter(|x| Some(x.1) == max).min().filter(|_| cap.iter().any(|x| Some(x.1) != max))
    {
        let d = cpu.join(format!("cpu{}/cpufreq", big));
        let steps = std::fs::read_to_string(d.join("scaling_available_frequencies")).unwrap_or_default();
        let floor = want.running.then_some(CPU_RUN_KHZ);
        out.push(Clock { min: d.join("scaling_min_freq"), steps: parse(&steps), floor });
    }
    let mut gpus: Vec<PathBuf> = std::fs::read_dir(root.join("class/devfreq"))
        .map(|d| d.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".gpu")).map(|e| e.path()).collect())
        .unwrap_or_default();
    gpus.sort();
    for d in gpus {
        let steps = std::fs::read_to_string(d.join("available_frequencies")).unwrap_or_default();
        let floor =
            [want.running.then_some(GPU_RUN_HZ), want.gpu_helper.then_some(GPU_HELPER_HZ)].into_iter().flatten().max();
        out.push(Clock { min: d.join("min_freq"), steps: parse(&steps), floor });
    }
    out
}

fn parse(steps: &str) -> Vec<u64> {
    steps.split_whitespace().filter_map(|v| v.parse().ok()).collect()
}

/// The lowest step of `steps` at or above `floor`, else the highest.
fn step(steps: &[u64], floor: u64) -> Option<u64> {
    steps.iter().copied().filter(|&s| s >= floor).min().or(steps.iter().copied().max())
}

impl Floors {
    /// Applies the floors, keeping the value each minimum had before its first raise; the errors, one line each.
    pub fn apply(&mut self, root: &Path, want: Want) -> Vec<String> {
        self.apply_with(root, want, |path, v| std::fs::write(path, v.to_string()))
    }

    /// `apply` with the write of a minimum in `write`. A minimum counts as set only when it reads back as written
    /// (the kernel caps a minimum above the maximum a thermal limit leaves); one that reads back otherwise is an error,
    /// and is kept for its restore when it moved off the value before. A raised minimum whose file is gone (the
    /// device went away) is dropped with an error line: there is nothing to restore.
    pub fn apply_with(
        &mut self,
        root: &Path,
        want: Want,
        write: impl FnMut(&Path, u64) -> std::io::Result<()>,
    ) -> Vec<String> {
        self.reconcile(root, want, write, &mut Vec::new())
    }

    fn reconcile(
        &mut self,
        root: &Path,
        want: Want,
        mut write: impl FnMut(&Path, u64) -> std::io::Result<()>,
        notices: &mut Vec<String>,
    ) -> Vec<String> {
        let mut errors = Vec::new();
        let file = receipt::path(root);
        self.saved = match receipt::load(&file, root) {
            Ok(saved) => saved,
            Err(e) => return vec![format!("{}: {e}", file.display())],
        };
        let mut targets = Vec::new();
        for c in clocks(root, want) {
            let saved = self.saved.iter().find(|s| s.0 == c.min).map(|s| s.1);
            let Some(now) = number(&c.min) else {
                if saved.is_some() || c.floor.is_some() {
                    errors.push(format!("{}: cannot read minimum", c.min.display()));
                }
                continue;
            };
            let base = saved.unwrap_or(now);
            let target = match c.floor {
                Some(f) => match step(&c.steps, f) {
                    // RUN never lowers a current minimum. STOP with the helper may lower
                    // our RUN floor to its helper floor; the receipt still owns the restore.
                    Some(s) => {
                        let floor = base.max(s);
                        if want.running && now > floor {
                            if let Some(prior) = saved {
                                notices.push(format!(
                                    "{}: keeping higher minimum {now}, receipt restores {prior}",
                                    c.min.display()
                                ));
                            }
                            now
                        } else {
                            floor
                        }
                    }
                    None => {
                        errors.push(format!("{}: missing clock steps", c.min.display()));
                        continue;
                    }
                },
                None => base,
            };
            targets.push((c.min, now, target, base));
        }
        let mut pending = self.saved.clone();
        for (path, now, target, base) in &targets {
            if now != target && !pending.iter().any(|s| &s.0 == path) {
                pending.push((path.clone(), *base));
            }
        }
        if pending != self.saved {
            if let Err(e) = receipt::store(&file, root, &pending) {
                return vec![format!("{}: {e}", file.display())];
            }
        }
        self.saved = pending.clone();
        pending.retain(|(path, _)| match path.try_exists() {
            Ok(false) => {
                errors.push(format!("{}: gone, its floor is dropped", path.display()));
                false
            }
            _ => {
                if !targets.iter().any(|t| t.0 == *path) && errors.is_empty() {
                    errors.push(format!("{}: clock unavailable", path.display()));
                }
                true
            }
        });
        for (path, now, target, base) in targets {
            if now != target {
                if let Err(e) = write(&path, target) {
                    errors.push(format!("{}: {e}", path.display()));
                    continue;
                }
                let actual = number(&path);
                if actual != Some(target) {
                    errors.push(format!(
                        "{}: wrote {}, reads {}",
                        path.display(),
                        target,
                        actual.map_or("nothing".into(), |n| n.to_string())
                    ));
                    continue;
                }
            }
            if target == base {
                pending.retain(|entry| entry.0 != path);
            }
        }
        if pending != self.saved {
            match receipt::store(&file, root, &pending) {
                Ok(()) => self.saved = pending,
                Err(e) => errors.push(format!("{}: {e}", file.display())),
            }
        }
        errors
    }
}

/// `perf.clocks = off` in system.conf, or OOS_CLOCKS=0: no floors while the acquisition runs.
const OFF: crate::sysconf::Flag = crate::sysconf::Flag { key: "perf.clocks", env: Some("OOS_CLOCKS"), on: "off" };

/// The floors of the scope (`/sys`) and what they are for now.
#[cfg(target_os = "linux")]
static STATE: std::sync::Mutex<Controller> = std::sync::Mutex::new(Controller {
    want: Want { running: false, gpu_helper: false },
    applied: false,
    retry: None,
    floors: Floors { saved: Vec::new() },
});

#[cfg(any(test, target_os = "linux"))]
struct Controller {
    want: Want,
    applied: bool,
    retry: Option<std::time::Instant>,
    floors: Floors,
}

#[cfg(any(test, target_os = "linux"))]
impl Controller {
    fn update(&mut self, root: &Path, now: std::time::Instant, change: impl FnOnce(&mut Want)) -> Vec<String> {
        let previous = self.want;
        change(&mut self.want);
        if previous == self.want && (self.applied || self.retry.is_some_and(|due| now < due)) {
            return Vec::new();
        }
        let mut notices = Vec::new();
        let errors =
            self.floors.reconcile(root, self.want, |path, v| std::fs::write(path, v.to_string()), &mut notices);
        if errors.is_empty() {
            self.applied = true;
            self.retry = None;
        } else {
            self.applied = false;
            if self.retry.replace(now + std::time::Duration::from_secs(1)).is_some() {
                return Vec::new();
            }
        }
        notices.extend(errors);
        notices
    }
}

fn update(change: impl FnOnce(&mut Want)) {
    #[cfg(target_os = "linux")]
    if !cfg!(any(test, feature = "testkit")) {
        let messages = STATE.lock().unwrap_or_else(|e| e.into_inner()).update(
            Path::new("/sys"),
            std::time::Instant::now(),
            change,
        );
        if !messages.is_empty() {
            eprintln!("oos-ui: clock floor: {}", messages.join(", "));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = change;
}

/// The hardware acquisition runs (RUN) or not (STOP, and when oos-ui ends).
pub fn running(on: bool) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let on = on && *ENABLED.get_or_init(|| !OFF.get());
    update(|w| w.running = on);
}

/// The GPU helper runs or not (`gpu.rs`).
pub fn gpu_helper(on: bool) {
    update(|w| w.gpu_helper = on);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_reads_both_files() {
        OFF.check_both_files();
    }

    /// An RK3399 under a scratch directory: four A53 and two A72, the A72 policy's minimum `cpu_min`, a GPU at
    /// `gpu_min` and another devfreq device.
    fn rk3399(cpu_min: u64, gpu_min: u64) -> PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("oos-clockfloor-{}-{}", std::process::id(), n));
        let put = |p: &str, v: &str| {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, v).unwrap();
        };
        for c in 0..6 {
            put(&format!("devices/system/cpu/cpu{}/cpu_capacity", c), if c < 4 { "485\n" } else { "1024\n" });
        }
        put("devices/system/cpu/cpu4/cpufreq/scaling_available_frequencies", "408000 816000 1416000 1800000 \n");
        put("devices/system/cpu/cpu4/cpufreq/scaling_min_freq", &format!("{}\n", cpu_min));
        put("class/devfreq/ff9a0000.gpu/available_frequencies", "200000000 400000000 600000000 800000000\n");
        put("class/devfreq/ff9a0000.gpu/min_freq", &format!("{}\n", gpu_min));
        put("class/devfreq/dmc/available_frequencies", "200000000 800000000\n");
        put("class/devfreq/dmc/min_freq", "200000000\n");
        root
    }

    fn mins(root: &Path) -> (u64, u64, u64) {
        let r = |p: &str| number(&root.join(p)).unwrap();
        (
            r("devices/system/cpu/cpu4/cpufreq/scaling_min_freq"),
            r("class/devfreq/ff9a0000.gpu/min_freq"),
            r("class/devfreq/dmc/min_freq"),
        )
    }

    const RUN: Want = Want { running: true, gpu_helper: false };
    const HELPER: Want = Want { running: false, gpu_helper: true };
    const BOTH: Want = Want { running: true, gpu_helper: true };

    // Break it catches: a floor on the little cores or another devfreq device, STOP not restoring what was there
    // before, a minimum lowered by a floor, the helper's floor lost on STOP, a write each frame, a floor of a crashed
    // run kept for good.
    #[test]
    fn run_raises_the_a72_and_gpu_minimums_and_stop_restores_them() {
        let root = rk3399(816000, 200000000);
        let mut f = Floors::default();
        assert!(f.apply(&root, RUN).is_empty());
        assert_eq!(mins(&root), (1416000, 600000000, 200000000));
        assert!(f.apply_with(&root, RUN, |_, _| panic!("unchanged RUN wrote a minimum")).is_empty());
        assert!(f.apply(&root, Want::default()).is_empty());
        assert_eq!(mins(&root), (816000, 200000000, 200000000));
        assert!(f.saved.is_empty());
        // with the GPU helper: 400 MHz, 600 while running, 400 again on STOP, the old minimum when it ends
        f.apply(&root, HELPER);
        assert_eq!(mins(&root).1, 400000000);
        f.apply(&root, BOTH);
        assert_eq!(mins(&root), (1416000, 600000000, 200000000));
        f.apply(&root, HELPER);
        assert_eq!(mins(&root), (816000, 400000000, 200000000));
        f.apply(&root, Want::default());
        assert_eq!(mins(&root), (816000, 200000000, 200000000));
        std::fs::remove_dir_all(&root).unwrap();
        // a minimum already above the floor stays
        let root = rk3399(1800000, 800000000);
        let mut f = Floors::default();
        assert!(f.apply_with(&root, BOTH, |_, _| panic!("higher minimum was written")).is_empty());
        f.apply(&root, Want::default());
        assert_eq!(mins(&root), (1800000, 800000000, 200000000));
        std::fs::remove_dir_all(&root).unwrap();
        // A fresh controller can restore a non-default minimum after a crash.
        let root = rk3399(816000, 400000000);
        Floors::default().apply(&root, RUN);
        Floors::default().apply(&root, Want::default());
        assert_eq!(mins(&root), (816000, 400000000, 200000000));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn restart_run_does_not_lower_a_higher_current_minimum() {
        let root = rk3399(816000, 200000000);
        assert!(Floors::default().apply(&root, RUN).is_empty());
        std::fs::write(root.join("devices/system/cpu/cpu4/cpufreq/scaling_min_freq"), "1800000").unwrap();
        std::fs::write(root.join("class/devfreq/ff9a0000.gpu/min_freq"), "800000000").unwrap();
        assert!(Floors::default().apply(&root, RUN).is_empty());
        assert_eq!(mins(&root), (1800000, 800000000, 200000000));
        assert!(Floors::default().apply(&root, Want::default()).is_empty());
        assert_eq!(mins(&root), (816000, 200000000, 200000000));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restart_reports_higher_minima_with_their_original_receipt_values() {
        let root = rk3399(816000, 200000000);
        assert!(Floors::default().apply(&root, RUN).is_empty());
        let file = receipt::path(&root);
        let original = std::fs::read(&file).unwrap();
        let cpu = root.join("devices/system/cpu/cpu4/cpufreq/scaling_min_freq");
        let gpu = root.join("class/devfreq/ff9a0000.gpu/min_freq");
        let now = std::time::Instant::now();
        let mut restart = Controller { want: Want::default(), applied: false, retry: None, floors: Floors::default() };
        assert!(restart.update(&root, now, |w| *w = RUN).is_empty());
        assert_eq!(std::fs::read(&file).unwrap(), original);
        assert_eq!(mins(&root), (1416000, 600000000, 200000000));

        std::fs::write(&cpu, "1800000").unwrap();
        std::fs::write(&gpu, "800000000").unwrap();

        let mut controller =
            Controller { want: Want::default(), applied: false, retry: None, floors: Floors::default() };
        assert_eq!(
            controller.update(&root, now, |w| *w = RUN),
            [
                format!("{}: keeping higher minimum 1800000, receipt restores 816000", cpu.display()),
                format!("{}: keeping higher minimum 800000000, receipt restores 200000000", gpu.display()),
            ]
        );
        assert!(controller.applied);
        assert!(controller.retry.is_none());
        assert_eq!(std::fs::read(&file).unwrap(), original);
        assert_eq!(mins(&root), (1800000, 800000000, 200000000));
        assert!(controller.update(&root, now, |_| {}).is_empty());
        assert!(controller.update(&root, now, |w| *w = Want::default()).is_empty());
        assert_eq!(mins(&root), (816000, 200000000, 200000000));
        assert!(!file.exists());

        std::fs::write(&cpu, "1800000").unwrap();
        std::fs::write(&gpu, "800000000").unwrap();
        assert!(controller.update(&root, now, |w| *w = RUN).is_empty());
        assert_eq!(mins(&root), (1800000, 800000000, 200000000));
        assert!(!file.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn storing_an_empty_receipt_is_idempotent() {
        let root = rk3399(816000, 200000000);
        assert!(receipt::store(&receipt::path(&root), &root, &[]).is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_restores_survive_restart_until_verified() {
        let root = rk3399(816000, 400000000);
        let receipt = receipt::path(&root);
        let mut f = Floors::default();
        assert!(f
            .apply_with(&root, RUN, |p, v| {
                assert_eq!(super::receipt::load(&receipt, &root)?.len(), 2);
                std::fs::write(p, v.to_string())
            })
            .is_empty());
        let errors = f.apply_with(&root, Want::default(), |p, _| {
            if p.ends_with("min_freq") {
                return Err(std::io::Error::other("write failed"));
            }
            Ok(())
        });
        assert_eq!(errors.len(), 2);
        let cpu = root.join("devices/system/cpu/cpu4/cpufreq/scaling_min_freq");
        std::fs::write(&cpu, "?").unwrap();
        let errors = Floors::default().apply(&root, Want::default());
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("cannot read"));
        assert!(receipt.exists());
        std::fs::write(cpu, "1200000").unwrap();
        assert!(Floors::default().apply(&root, Want::default()).is_empty());
        assert_eq!(mins(&root), (816000, 400000000, 200000000));
        assert!(!receipt.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_or_unpublishable_receipts_leave_minima_alone() {
        let root = rk3399(CPU_RUN_KHZ, GPU_HELPER_HZ);
        let file = receipt::path(&root);
        let mut controller =
            Controller { want: Want::default(), applied: false, retry: None, floors: Floors::default() };
        let now = std::time::Instant::now();
        std::fs::write(&file, "class/devfreq/ff9a0000.gpu/min_freq\t1\n../other\t1\n").unwrap();
        assert_eq!(controller.update(&root, now, |w| *w = RUN).len(), 1);
        std::fs::remove_file(&file).unwrap();
        // Force publication to fail before the first raise.
        let stage = root.join("oos-clockfloor.new");
        std::fs::create_dir(&stage).unwrap();
        assert!(controller.update(&root, now + std::time::Duration::from_secs(1), |_| {}).is_empty());
        assert_eq!(mins(&root), (CPU_RUN_KHZ, GPU_HELPER_HZ, 200000000));
        std::fs::remove_dir(stage).unwrap();
        assert!(controller.update(&root, now + std::time::Duration::from_secs(1), |_| {}).is_empty());
        assert!(!file.exists());
        assert!(controller.update(&root, now + std::time::Duration::from_secs(2), |_| {}).is_empty());
        assert_eq!(mins(&root).1, GPU_RUN_HZ);
        assert!(controller.update(&root, now + std::time::Duration::from_secs(2), |w| *w = Want::default()).is_empty());
        assert_eq!(mins(&root), (CPU_RUN_KHZ, GPU_HELPER_HZ, 200000000));
        assert!(!file.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    // Break it catches: a value outside the table written, a write on a SoC whose cores are all alike, a panic or a
    // write without the files.
    #[test]
    fn the_floor_is_a_step_of_the_table_and_missing_files_are_skipped() {
        let root = rk3399(408000, 200000000);
        std::fs::write(root.join("devices/system/cpu/cpu4/cpufreq/scaling_available_frequencies"), "408000 1200000")
            .unwrap();
        std::fs::write(root.join("class/devfreq/ff9a0000.gpu/available_frequencies"), "200000000 700000000").unwrap();
        let mut f = Floors::default();
        assert!(f.apply(&root, RUN).is_empty());
        assert_eq!(mins(&root), (1200000, 700000000, 200000000));
        assert!(f.apply(&root, Want::default()).is_empty());
        for c in 4..6 {
            std::fs::write(root.join(format!("devices/system/cpu/cpu{}/cpu_capacity", c)), "485").unwrap();
        }
        assert!(f.apply(&root, RUN).is_empty());
        assert_eq!(mins(&root), (408000, 700000000, 200000000), "all cores alike: the GPU only");
        assert!(f.apply(&root, Want::default()).is_empty());
        std::fs::remove_dir_all(root.join("class")).unwrap();
        assert!(f.apply_with(&root, RUN, |_, _| panic!("missing clock written")).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
        assert!(f.apply_with(&root, RUN, |_, _| panic!("missing clock written")).is_empty());
    }

    // Break it catches: a floor the kernel capped counted as set (no error, so no second try), its raise forgotten so
    // STOP does not restore it, or a raised GPU minimum whose device went away kept for ever.
    #[test]
    fn a_floor_counts_only_when_it_reads_back_and_a_gone_device_is_dropped() {
        let root = rk3399(816000, 200000000);
        let mut f = Floors::default();
        // a thermal cap at 1.2 GHz on the big cores: the minimum reads back lower than written
        let errors = f.apply_with(&root, RUN, |p, v| {
            let capped = if p.ends_with("scaling_min_freq") { v.min(1_200_000) } else { v };
            std::fs::write(p, capped.to_string())
        });
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(errors[0].contains("wrote 1416000, reads 1200000"), "{}", errors[0]);
        assert_eq!(mins(&root), (1200000, 600000000, 200000000));
        assert!(f.apply(&root, Want::default()).is_empty(), "STOP restores the capped raise too");
        assert_eq!(mins(&root), (816000, 200000000, 200000000));
        // the GPU raised, then its devfreq node gone: dropped once with a line, nothing written for it
        assert!(f.apply(&root, RUN).is_empty());
        std::fs::remove_dir_all(root.join("class/devfreq/ff9a0000.gpu")).unwrap();
        let errors = f.apply(&root, Want::default());
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(errors[0].contains("gone"), "{}", errors[0]);
        let cpu = number(&root.join("devices/system/cpu/cpu4/cpufreq/scaling_min_freq"));
        assert!(f.saved.is_empty() && cpu == Some(816000));
        assert!(f.apply(&root, Want::default()).is_empty(), "said once");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
