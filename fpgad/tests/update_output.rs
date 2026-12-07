// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! A vanished CLI reader must not turn success into an abort, or an error into a panic.

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};

fn closed_reader() -> Stdio {
    let (writer, reader) = UnixStream::pair().unwrap();
    drop(reader);
    Stdio::from(OwnedFd::from(writer))
}

#[test]
fn closed_stdout_preserves_success_after_key_publication() {
    let path = std::env::temp_dir().join(format!("oos-output-key-{}", std::process::id()));
    let status = Command::new(env!("CARGO_BIN_EXE_oos-update"))
        .args(["keygen", "--out"])
        .arg(&path)
        .stdout(closed_reader())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "{}", status);
    assert!(std::fs::metadata(&path).unwrap().len() > 0);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn closed_stderr_preserves_the_command_error() {
    let status = Command::new(env!("CARGO_BIN_EXE_oos-update"))
        .arg("unknown-command")
        .stdout(Stdio::null())
        .stderr(closed_reader())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
}

#[test]
fn install_with_both_readers_closed_still_writes_verifies_and_arms() {
    use oos_hal::update::{card::*, ed25519, hash, pkg, State};
    use std::io::{Read, Seek, SeekFrom, Write};
    let dir = std::env::temp_dir().join(format!("oos-output-install-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let image = boot_image();
    let seed = [9; 32];
    std::fs::write(dir.join("package"), pkg::build(&seed, "20261130-test", "test", &image).unwrap()).unwrap();
    std::fs::write(dir.join("keys"), format!("{}\n", hash::hex(&ed25519::public_key(&seed)))).unwrap();
    let mut card =
        std::fs::OpenOptions::new().create(true).truncate(true).read(true).write(true).open(dir.join("card")).unwrap();
    card.set_len(OOSDATA_LBA * SECTOR).unwrap();
    card.seek(SeekFrom::Start(PARM_LBA * SECTOR)).unwrap();
    card.write_all(oos_hal::target::ACTIVE.parm_marks.join(" ").as_bytes()).unwrap();
    card.seek(SeekFrom::Start(BOOT_LBA * SECTOR)).unwrap();
    card.write_all(b"KRNL").unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_oos-update"))
        .arg("install")
        .arg(dir.join("package"))
        .args(["--execute", "--no-kexec", "--card"])
        .arg(dir.join("card"))
        .arg("--keys")
        .arg(dir.join("keys"))
        .arg("--state")
        .arg(dir.join("state"))
        .stdout(closed_reader())
        .stderr(closed_reader())
        .status()
        .unwrap();
    assert!(status.success(), "{}", status);
    let state = State::load(&dir.join("state")).unwrap();
    assert_eq!(state.trial, Some(0));
    assert_eq!(state.current.unwrap().sha256, hash::sha256(&image));
    let mut actual = vec![0; image.len()];
    card.seek(SeekFrom::Start(RECOVERY_LBA * SECTOR)).unwrap();
    card.read_exact(&mut actual).unwrap();
    assert_eq!(actual, image);
    let mut magic = [0; 4];
    card.seek(SeekFrom::Start(BOOT_LBA * SECTOR)).unwrap();
    card.read_exact(&mut magic).unwrap();
    assert_eq!(&magic, b"OOSK");
    assert!(!oos_hal::update::busy(&dir.join("state")));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The smallest boot image the update's image check takes.
fn boot_image() -> Vec<u8> {
    use oos_hal::update::hash;
    let mut image = vec![0u8; 8192];
    image[..8].copy_from_slice(b"ANDROID!");
    for (at, value) in [(8, 4096u32), (12, 0x0028_0000), (16, 4), (20, 0x04bf_0000), (36, 2048)] {
        image[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    image[2048 + 0x38..2048 + 0x3c].copy_from_slice(b"ARM\x64");
    let id = hash::sha1(&[
        &image[2048..6144],
        &4096u32.to_le_bytes(),
        &image[6144..6148],
        &4u32.to_le_bytes(),
        &[],
        &0u32.to_le_bytes(),
        &image[32..576],
    ]);
    image[576..596].copy_from_slice(&id);
    image
}

/// `pack` writes the release statement (ADR 0106), and `verify` names it and the package's SHA-256.
#[test]
fn verify_names_the_release_statement_and_the_package_digest() {
    use oos_hal::update::{ed25519, hash};
    let dir = std::env::temp_dir().join(format!("oos-output-release-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("image"), boot_image()).unwrap();
    std::fs::write(dir.join("key"), format!("{}\n", hash::hex(&[9; 32]))).unwrap();
    std::fs::write(dir.join("release-key"), format!("{}\n", hash::hex(&[5; 32]))).unwrap();
    std::fs::write(dir.join("keys"), format!("{}\n", hash::hex(&ed25519::public_key(&[9; 32])))).unwrap();
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_oos-update")).current_dir(&dir).args(args).output().unwrap();
        assert!(o.status.success(), "{:?}: {}", args, String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    let pack = ["pack", "--image", "image", "--build", "20261207-test", "--key", "key"];
    let att = hash::hex(&[0xab; 32]);
    run(&[
        &pack[..],
        &["--out", "release", "--release", "v0.3.0", "--attestation", &att, "--release-key", "release-key"],
    ]
    .concat());
    run(&[&pack[..], &["--out", "plain"]].concat());
    // keys/release.pub does not list this release key: the statement is shown, not checked
    let out = run(&["verify", "release", "--keys", "keys"]);
    assert!(out.contains("NOT CHECKED: says release v0.3.0"), "{}", out);
    let digest = hash::hex(&hash::sha256(&std::fs::read(dir.join("release")).unwrap()));
    assert!(out.contains(&format!("package sha256 {}", digest)), "{}", out);
    assert!(run(&["verify", "plain", "--keys", "keys"]).contains("not a release of dekajoule/oos"));
    let o = Command::new(env!("CARGO_BIN_EXE_oos-update"))
        .current_dir(&dir)
        .args([&pack[..], &["--out", "x", "--release", "v0.3.0"]].concat())
        .output()
        .unwrap();
    assert!(!o.status.success(), "a release without its attestation and key");
    std::fs::remove_dir_all(dir).unwrap();
}
