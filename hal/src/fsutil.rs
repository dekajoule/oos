// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Files replaced in one step: a temporary file next to the target, fsync, rename, then the directory synced. The scope
//! is switched off at the mains, so a later start finds either the old file or the new one, never a part.

use std::io::Write;
use std::path::{Path, PathBuf};

/// The helper that brings the card to a clean state before the power goes or another kernel starts: the USB stick
/// unmounted, everything synced, the data partition read only (`rootfs/initramfs/bin/oos-data-close`).
pub const DATA_CLOSE: &str = "/bin/oos-data-close";

/// Runs `DATA_CLOSE` with `what` (`close` or `reopen`): its line, or why it failed (the helper's own steps have time
/// limits).
pub fn data_close(what: &str) -> Result<String, String> {
    let out =
        std::process::Command::new(DATA_CLOSE).arg(what).output().map_err(|e| format!("{}: {}", DATA_CLOSE, e))?;
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(line)
    } else {
        Err(if line.is_empty() { format!("{} {}: {}", DATA_CLOSE, what, out.status) } else { line })
    }
}

/// Whether to sync the directory after a backup, publication or rollback, and how to handle failure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DirSync {
    /// the directory is not synced
    Skip,
    /// synced, a failure is ignored
    #[default]
    BestEffort,
    /// synced, a failure is the caller's error
    Required,
}

impl DirSync {
    fn sync(self, path: &Path, sync: &mut impl FnMut(&Path) -> std::io::Result<()>) -> std::io::Result<()> {
        match self {
            Self::Skip => Ok(()),
            Self::BestEffort => {
                let _ = sync(path);
                Ok(())
            }
            Self::Required => sync(path),
        }
    }
}

/// How `write_atomic` writes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Opts<'a> {
    /// the temporary file; None = the target's path with `.new` appended
    pub tmp: Option<&'a Path>,
    /// the old file is kept as the target's path with `.bak` appended
    pub bak: bool,
    /// the mode a new file gets (Unix), e.g. 0o600 for keys
    pub mode: Option<u32>,
    pub dir_sync: DirSync,
}

/// `path` with `ext` appended to its whole name (`a.conf` -> `a.conf.new`).
fn appended(path: &Path, ext: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(ext);
    PathBuf::from(s)
}

/// Replaces `path` with `bytes` in one step (see the module). The directory must exist.
pub fn write_atomic(path: &Path, bytes: &[u8], o: &Opts) -> std::io::Result<()> {
    write_atomic_with(
        path,
        bytes,
        o,
        |from, to| std::fs::hard_link(from, to),
        |from, to| std::fs::rename(from, to),
        sync_dir,
    )
}

fn write_atomic_with(
    path: &Path,
    bytes: &[u8],
    o: &Opts,
    mut link: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    mut sync: impl FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let staged = Prepared::new(path, bytes, o)?;
    staged.backup_with(&mut link, &mut rename, &mut sync)?;
    staged.publish(&mut rename)?;
    o.dir_sync.sync(path, &mut sync).map_err(|e| std::io::Error::other(Published(e)))
}

/// The replacement is visible, but syncing its directory failed. Retrying is a new save.
#[derive(Debug)]
pub struct Published(pub std::io::Error);

impl std::fmt::Display for Published {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "published, but directory sync failed: {}", self.0)
    }
}

impl std::error::Error for Published {}

/// A synced replacement kept beside its target until publication. Dropping it removes leftover staging files.
pub struct Prepared {
    path: PathBuf,
    tmp: PathBuf,
    bak: bool,
    existed: bool,
    dir_sync: DirSync,
}

impl Prepared {
    pub fn new(path: &Path, bytes: &[u8], o: &Opts) -> std::io::Result<Self> {
        let tmp = o.tmp.map_or_else(|| appended(path, ".new"), Path::to_path_buf);
        if tmp == path || tmp == appended(path, ".bak") || tmp == appended(path, ".bak.new") {
            return Err(std::io::Error::other("temporary path overlaps live or backup file"));
        }
        let staged =
            Self { path: path.to_path_buf(), tmp, bak: o.bak, existed: path.try_exists()?, dir_sync: o.dir_sync };
        remove_stale(&staged.tmp)?;
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        if let Some(mode) = o.mode {
            std::os::unix::fs::OpenOptionsExt::mode(&mut open, mode);
        }
        let mut f = open.open(&staged.tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(staged)
    }

    pub fn backup(&self, rename: &mut impl FnMut(&Path, &Path) -> std::io::Result<()>) -> std::io::Result<()> {
        self.backup_with(&mut |from, to| std::fs::hard_link(from, to), rename, &mut sync_dir)
    }

    fn backup_with(
        &self,
        link: &mut impl FnMut(&Path, &Path) -> std::io::Result<()>,
        rename: &mut impl FnMut(&Path, &Path) -> std::io::Result<()>,
        sync: &mut impl FnMut(&Path) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        if self.bak && self.existed {
            let pending = appended(&self.path, ".bak.new");
            remove_stale(&pending)?;
            // Linking preserves the live name if either this step or publication fails.
            link(&self.path, &pending)?;
            let result = rename(&pending, &appended(&self.path, ".bak"));
            let _ = std::fs::remove_file(pending);
            result?;
            self.dir_sync.sync(&self.path, sync)?;
        }
        Ok(())
    }

    pub fn publish(&self, rename: &mut impl FnMut(&Path, &Path) -> std::io::Result<()>) -> std::io::Result<()> {
        rename(&self.tmp, &self.path)
    }

    /// Restore the old generation without consuming its backup. Call for every published file even after an error.
    pub fn rollback(&self) -> std::io::Result<()> {
        if self.existed {
            let restore = appended(&self.path, ".restore.new");
            remove_stale(&restore)?;
            std::fs::hard_link(appended(&self.path, ".bak"), &restore)?;
            std::fs::rename(&restore, &self.path)?;
        } else {
            std::fs::remove_file(&self.path)?;
        }
        self.dir_sync.sync(&self.path, &mut sync_dir)
    }
}

fn remove_stale(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.tmp);
    }
}

/// Removes `path` for good: unlinks it, then syncs its directory (like `DirSync::Required`), so a power cut afterwards
/// does not bring the file back. A missing file is not an error, and the directory is synced all the same: an earlier
/// unlink may have been cut off before its directory sync, and only the sync makes the absence durable.
pub fn remove_durable(path: &Path) -> std::io::Result<()> {
    remove_durable_with(path, sync_dir)
}

fn remove_durable_with(path: &Path, mut sync: impl FnMut(&Path) -> std::io::Result<()>) -> std::io::Result<()> {
    remove_stale(path)?;
    DirSync::Required.sync(path, &mut sync)
}

/// Makes a rename or a removal of `path` durable: syncs the directory it is in.
pub fn sync_dir(path: &Path) -> std::io::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("oos-fsutil-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    // Break it catches: a temporary file left behind, a backup of the new instead of the old content, a key file
    // readable by others
    #[test]
    fn a_file_is_replaced_with_backup_and_mode() {
        let d = dir("replace");
        let p = d.join("a.hex");
        write_atomic(&p, b"one", &Opts::default()).unwrap();
        write_atomic(
            &p,
            b"two",
            &Opts { bak: true, mode: Some(0o600), dir_sync: DirSync::Required, ..Default::default() },
        )
        .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert_eq!(std::fs::read(d.join("a.hex.bak")).unwrap(), b"one");
        assert!(!d.join("a.hex.new").exists());
        let tmp = d.join("b.tmp");
        write_atomic(&d.join("b"), b"x", &Opts { tmp: Some(&tmp), mode: Some(0o600), ..Default::default() }).unwrap();
        assert!(!tmp.exists() && std::fs::read(d.join("b")).unwrap() == b"x");
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(d.join("b")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    fn backup_fixture(name: &str) -> (PathBuf, PathBuf) {
        let d = dir(name);
        let live = d.join("cal.hex");
        std::fs::write(&live, b"old").unwrap();
        std::fs::write(appended(&live, ".bak"), b"previous").unwrap();
        (d, live)
    }

    #[test]
    fn failed_backup_link_keeps_live_and_previous_backup() {
        let (d, live) = backup_fixture("backup-link");
        let pending = appended(&live, ".bak.new");
        let error = write_atomic_with(
            &live,
            b"new",
            &Opts { bak: true, ..Default::default() },
            |from, to| {
                assert_eq!(from, live);
                assert_eq!(to, pending);
                Err(std::io::Error::from_raw_os_error(libc::EMLINK))
            },
            |_, _| panic!("rename after a failed backup link"),
            |_| panic!("directory sync after a failed backup link"),
        )
        .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EMLINK));
        assert_eq!(std::fs::read(&live).unwrap(), b"old");
        assert_eq!(std::fs::read(appended(&live, ".bak")).unwrap(), b"previous");
        assert!(!pending.try_exists().unwrap());
        assert!(!appended(&live, ".new").try_exists().unwrap());
        assert_backup_retry(&live);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn failed_backup_rename_keeps_live_and_previous_backup() {
        let (d, live) = backup_fixture("backup-rename");
        let backup = appended(&live, ".bak");
        let pending = appended(&live, ".bak.new");
        let error = write_atomic_with(
            &live,
            b"new",
            &Opts { bak: true, ..Default::default() },
            |from, to| std::fs::hard_link(from, to),
            |from, to| {
                assert_eq!(from, pending);
                assert_eq!(to, backup);
                assert_eq!(std::fs::read(from).unwrap(), b"old");
                assert_eq!(std::fs::read(&live).unwrap(), b"old");
                assert_eq!(std::fs::read(to).unwrap(), b"previous");
                Err(std::io::Error::from_raw_os_error(libc::EIO))
            },
            |_| panic!("directory sync after a failed backup rename"),
        )
        .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EIO));
        assert_eq!(std::fs::read(&live).unwrap(), b"old");
        assert_eq!(std::fs::read(&backup).unwrap(), b"previous");
        assert!(!pending.try_exists().unwrap());
        assert!(!appended(&live, ".new").try_exists().unwrap());
        assert_backup_retry(&live);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn retry_replaces_stale_backup_staging_with_the_old_live_file() {
        let (d, live) = backup_fixture("backup-retry");
        let pending = appended(&live, ".bak.new");
        std::fs::hard_link(appended(&live, ".bak"), &pending).unwrap();
        assert_backup_retry(&live);
        std::fs::remove_dir_all(d).unwrap();
    }

    fn assert_backup_retry(live: &Path) {
        write_atomic(live, b"new", &Opts { bak: true, dir_sync: DirSync::Required, ..Default::default() }).unwrap();
        assert_eq!(std::fs::read(live).unwrap(), b"new");
        assert_eq!(std::fs::read(appended(live, ".bak")).unwrap(), b"old");
        assert!(!appended(live, ".bak.new").try_exists().unwrap());
        assert!(!appended(live, ".new").try_exists().unwrap());
    }

    // Break it catches: a symbolic link in the temporary file's place (a foreign stick) followed, so the file it points
    // to is written over; a temporary file left by an earlier attempt that stops the next write
    #[test]
    fn a_link_or_a_leftover_in_the_temporary_place_is_replaced_not_followed() {
        let d = dir("link");
        let victim = d.join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        let p = d.join("setup1.txt");
        std::os::unix::fs::symlink(&victim, d.join("setup1.txt.new")).unwrap();
        write_atomic(&p, b"new", &Opts { dir_sync: DirSync::Required, ..Default::default() }).unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
        assert!(!std::fs::symlink_metadata(&p).unwrap().file_type().is_symlink());
        std::fs::write(d.join("setup1.txt.new"), b"half").unwrap();
        write_atomic(&p, b"newer", &Opts::default()).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"newer");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    // Break it catches: the unlink not followed by a directory sync, so the file comes back after a power cut
    #[test]
    fn a_removed_file_is_gone_and_its_directory_synced() {
        let root = std::env::temp_dir().join(format!("oos-remove-durable-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("hold");
        std::fs::write(&file, b"x").unwrap();
        let mut synced = Vec::new();
        remove_durable_with(&file, |p| {
            assert!(!p.try_exists().unwrap(), "directory synced before the unlink");
            synced.push(p.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert_eq!(synced, std::slice::from_ref(&file));
        // a missing file is fine, and its directory is still synced
        remove_durable_with(&file, |p| {
            synced.push(p.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert_eq!(synced.len(), 2);
        remove_durable(&file).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_failed_directory_sync_after_a_remove_is_an_error() {
        let root = std::env::temp_dir().join(format!("oos-remove-sync-fails-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("limits.conf");
        std::fs::write(&file, b"x").unwrap();
        let error = remove_durable_with(&file, |_| Err(std::io::Error::from_raw_os_error(libc::EIO))).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EIO));
        assert!(!file.try_exists().unwrap());
        // a file that cannot be unlinked (here: a directory) is an error before any sync
        let error = remove_durable_with(&root, |_| panic!("directory sync after a failed unlink")).unwrap_err();
        assert_ne!(error.kind(), std::io::ErrorKind::NotFound);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn backup_and_publication_follow_the_requested_directory_sync_policy() {
        let root = std::env::temp_dir().join(format!("oos-sync-policy-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let live = root.join("cal.hex");
        for policy in [DirSync::Skip, DirSync::BestEffort, DirSync::Required] {
            for fail_at in [1, 2] {
                std::fs::write(&live, b"old").unwrap();
                let mut calls = 0;
                let result = write_atomic_with(
                    &live,
                    b"new",
                    &Opts { bak: true, dir_sync: policy, ..Default::default() },
                    |from, to| std::fs::hard_link(from, to),
                    |from, to| std::fs::rename(from, to),
                    |_| {
                        calls += 1;
                        if calls == fail_at {
                            Err(std::io::Error::other("injected directory sync failure"))
                        } else {
                            Ok(())
                        }
                    },
                );
                assert_eq!(
                    calls,
                    if policy == DirSync::Skip {
                        0
                    } else if policy == DirSync::Required {
                        fail_at
                    } else {
                        2
                    }
                );
                assert_eq!(result.is_err(), policy == DirSync::Required);
                let published = policy != DirSync::Required || fail_at == 2;
                assert_eq!(std::fs::read(&live).unwrap(), if published { b"new" } else { b"old" });
                assert_eq!(std::fs::read(appended(&live, ".bak")).unwrap(), b"old");
                if let Err(error) = result {
                    assert_eq!(error.get_ref().unwrap().is::<Published>(), published);
                }
                assert!(!appended(&live, ".new").exists());
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_publish_keeps_live_calibration() {
        let root = std::env::temp_dir().join(format!("oos-failed-publish-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let live = root.join("cal.hex");
        std::fs::write(&live, b"old").unwrap();
        std::fs::write(appended(&live, ".bak"), b"previous").unwrap();
        let result = write_atomic_with(
            &live,
            b"new",
            &Opts { bak: true, ..Default::default() },
            |from, to| std::fs::hard_link(from, to),
            |from, to| {
                if to == live {
                    Err(std::io::Error::other("injected publish failure"))
                } else {
                    std::fs::rename(from, to)
                }
            },
            sync_dir,
        );
        assert!(result.is_err());
        assert_eq!(std::fs::read(&live).unwrap(), b"old");
        std::fs::remove_dir_all(root).unwrap();
    }
}
