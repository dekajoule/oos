// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ordinary starts through `boot`, with private notices and no saved device tree. Only card access fails on the
//! first start; reconciliation, counting, confirmation and rollback use the real update operations.

use super::*;
use std::io::{Seek, SeekFrom, Write};
use update::{hash, Entry};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

/// A tiny valid image with a distinct kernel and no device tree.
fn image(tag: u8) -> Vec<u8> {
    let kernel = [vec![tag; 56], b"ARM\x64".to_vec(), vec![tag; 4]].concat();
    let ramdisk = [tag; 4];
    let mut image = vec![0; 6144];
    image[..8].copy_from_slice(b"ANDROID!");
    for (offset, value) in [(8, 64u32), (12, 0x0028_0000), (16, 4), (20, 0x04bf_0000), (36, 2048)] {
        image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    let id = hash::sha1(&[
        &kernel,
        &64u32.to_le_bytes(),
        &ramdisk,
        &4u32.to_le_bytes(),
        &[],
        &0u32.to_le_bytes(),
        &image[32..576],
    ]);
    image[576..596].copy_from_slice(&id);
    image[2048..2112].copy_from_slice(&kernel);
    image[4096..4100].copy_from_slice(&ramdisk);
    card::check_image(&image).unwrap();
    image
}

/// A card file the update takes: stock selected, `recovery` and the rollback slot holding these images.
fn card_file(path: &Path, recovery: &[u8], slot: &[u8]) {
    let mut file = std::fs::File::create(path).unwrap();
    file.set_len((card::OOSDATA_LBA + 1) * card::SECTOR).unwrap();
    for (lba, bytes) in [
        (card::PARM_LBA, oos_hal::target::ACTIVE.parm_marks.join(" ").as_bytes()),
        (card::BOOT_LBA, b"KRNL"),
        (card::RECOVERY_LBA, recovery),
        (card::SLOT_LBA, slot),
    ] {
        file.seek(SeekFrom::Start(lba * card::SECTOR)).unwrap();
        file.write_all(bytes).unwrap();
    }
}

fn args(dir: &Path) -> Args {
    let path = |name: &str| dir.join(name).to_str().unwrap().to_string();
    Args {
        rest: Vec::new(),
        flags: Vec::new(),
        vals: vec![("--state".into(), path("state")), ("--card".into(), path("card"))],
    }
}

fn two_starts(confirmed: bool) {
    let f = Fixture(std::env::temp_dir().join(format!("oos-boot-reconcile-{}-{}", confirmed, std::process::id())));
    std::fs::create_dir(&f.0).unwrap();
    let path = f.0.join("state");
    let card_path = f.0.join("card");
    let args = args(&f.0);
    let candidate = image(2);
    let previous = image(1);
    let entry = |build: String, bytes: &[u8]| Entry {
        build,
        sha256: hash::sha256(bytes),
        len: bytes.len() as u64,
        release: None,
    };
    let current = entry(update::running_build().unwrap_or("20261130-000000".into()), &candidate);
    let previous = (entry("20261129-000000".into(), &previous), previous);
    State {
        current: Some(current.clone()),
        previous: Some(previous.0.clone()),
        trial: Some(0),
        kexec: Some(current.build.clone()),
        ..Default::default()
    }
    .save(&path)
    .unwrap();
    let mut notices = Vec::new();
    // Exercise the real early tree-preservation path with the same unavailable card as reconciliation.
    boot(&args, |m| notices.push(m.to_string()), keep_booted_tree);
    assert!(notices.iter().any(|m| m.contains("update reconciliation failed")), "{:?}", notices);
    let st = State::load(&path).unwrap();
    assert_eq!(st.trial, Some(1));
    assert_eq!(st.kexec.as_deref(), Some(current.build.as_str()));
    if confirmed {
        assert!(update::confirm_running(&path, Some(current.sha256), Some(&current.build)).unwrap());
    }

    // The card is readable on the next start, with the completed candidate and its valid rollback image.
    card_file(&card_path, &candidate, &previous.1);
    notices.clear();
    boot(&args, |m| notices.push(m.to_string()), |_, _| {});
    assert!(!notices.iter().any(|m| m.contains("not installed")), "{:?}", notices);
    let st = State::load(&path).unwrap();
    assert!(st.kexec.is_none() && st.staged.is_none());
    assert_eq!(st.trial, None);
    assert_eq!(st.current, Some(if confirmed { current.clone() } else { previous.0.clone() }));
    assert_eq!(st.previous, Some(previous.0.clone()));
    assert!(st.event.contains(if confirmed { "reconciled completed" } else { "rolled back" }), "{}", st.event);
    let expected = if confirmed { current } else { previous.0 };
    let mut card = Card::open(&card_path, false).unwrap();
    assert_eq!(card.read_image(card::Region::Recovery, expected.len as usize).unwrap().1, expected.sha256);
}

#[test]
fn failed_reconciliation_is_retried_after_the_first_trial_start() {
    two_starts(false);
}

#[test]
fn failed_reconciliation_is_retried_after_confirmation() {
    two_starts(true);
}

/// An ordinary start finds in `recovery` another image than the state names (written from the stock system): the
/// state forgets it before the start is counted, and keeps the rollback image.
#[test]
fn an_ordinary_start_untracks_an_image_written_outside_an_update() {
    let f = Fixture(std::env::temp_dir().join(format!("oos-boot-untracked-{}", std::process::id())));
    std::fs::create_dir(&f.0).unwrap();
    let (installed, previous, written) = (image(2), image(1), image(3));
    let entry = |build: &str, bytes: &[u8]| Entry {
        build: build.into(),
        sha256: hash::sha256(bytes),
        len: bytes.len() as u64,
        release: None,
    };
    let st = State {
        current: Some(entry("20261130-000000", &installed)),
        previous: Some(entry("20261129-000000", &previous)),
        ..Default::default()
    };
    st.save(&f.0.join("state")).unwrap();
    card_file(&f.0.join("card"), &written, &previous);
    boot(&args(&f.0), |m| panic!("no notice on the panel: {}", m), |_, _| {});
    let after = State::load(&f.0.join("state")).unwrap();
    assert_eq!(after.current, None);
    assert_eq!(after.previous, st.previous);
    assert!(after.event.contains("no longer holds build 20261130-000000"), "{}", after.event);
}
