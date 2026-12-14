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
    use std::io::{Read, Seek, SeekFrom};
    let dir = std::env::temp_dir().join(format!("oos-output-install-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let image = boot_image();
    let seed = [9; 32];
    std::fs::write(dir.join("package"), pkg::build(&seed, "20261130-test", "test", &image).unwrap()).unwrap();
    std::fs::write(dir.join("keys"), format!("{}\n", hash::hex(&ed25519::public_key(&seed)))).unwrap();
    let mut card = blank_card(&dir.join("card"));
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

/// A card file with the stock layout's marks, stock selected, nothing in `recovery`.
fn blank_card(path: &std::path::Path) -> std::fs::File {
    use oos_hal::update::card::*;
    use std::io::{Seek, SeekFrom, Write};
    let mut card = std::fs::OpenOptions::new().create(true).truncate(true).read(true).write(true).open(path).unwrap();
    card.set_len(OOSDATA_LBA * SECTOR).unwrap();
    card.seek(SeekFrom::Start(PARM_LBA * SECTOR)).unwrap();
    card.write_all(oos_hal::target::ACTIVE.parm_marks.join(" ").as_bytes()).unwrap();
    card.seek(SeekFrom::Start(BOOT_LBA * SECTOR)).unwrap();
    card.write_all(b"KRNL").unwrap();
    card
}

/// The install refuses before anything is written (ADR 0106): a release statement that does not hold, always, and
/// with `update.releases_only = on` a package that is no checked release, unless `--any-build`.
#[test]
fn install_refuses_a_false_statement_and_takes_only_releases_when_asked() {
    use oos_hal::update::{card::*, ed25519, hash, pkg};
    use std::io::{Read, Seek, SeekFrom};
    let dir = std::env::temp_dir().join(format!("oos-output-statement-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let image = boot_image();
    let seed = [9; 32];
    let plain = pkg::build(&seed, "20261130-test", "test", &image).unwrap();
    // a statement no release key signed, with two releases, signed with the package key as anyone can
    let mut m = pkg::verify_header(&plain, &[ed25519::public_key(&seed)]).unwrap().manifest;
    let (att, rsig) = (hash::hex(&[0; 32]), format!("{} {}", "0".repeat(16), "0".repeat(128)));
    for (k, v) in [("release", "v0.3.0"), ("release", "v9.0.0"), ("attestation", att.as_str()), ("rsig", &rsig)] {
        m.extra.push((k.into(), v.into()));
    }
    std::fs::write(dir.join("forged"), pkg::sign_manifest(&seed, &m, &image).unwrap()).unwrap();
    std::fs::write(dir.join("plain"), &plain).unwrap();
    std::fs::write(dir.join("keys"), format!("{}\n", hash::hex(&ed25519::public_key(&seed)))).unwrap();
    std::fs::write(dir.join("system.conf"), "# releases only\nupdate.releases_only = on # ADR 0106\n").unwrap();
    let mut card = blank_card(&dir.join("card"));
    let install = |package: &str, conf: &str, more: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_oos-update"))
            .current_dir(&dir)
            .args(["install", package, "--execute", "--no-kexec", "--card", "card", "--keys", "keys"])
            .args(["--state", "state"])
            .args(more)
            .env("OOS_CONF_FILES", conf)
            .output()
            .unwrap()
    };
    let mut untouched = |what: &str| {
        let mut recovery = vec![1; image.len()];
        card.seek(SeekFrom::Start(RECOVERY_LBA * SECTOR)).unwrap();
        card.read_exact(&mut recovery).unwrap();
        assert!(recovery.iter().all(|&b| b == 0), "{what}: recovery written");
        assert!(!dir.join("state").exists(), "{what}: state written");
    };
    for (package, conf, more, why) in [
        ("forged", "none", &[][..], "RELEASE STATEMENT INVALID"),
        ("forged", "none", &["--any-build"][..], "RELEASE STATEMENT INVALID"),
        ("plain", "system.conf", &[][..], "installs only releases"),
    ] {
        let o = install(package, conf, more);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.contains(why), "{package} {more:?}: {err}");
        untouched(package);
    }
    let o = install("plain", "system.conf", &["--any-build"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stdout).contains("not a release of dekajoule/oos"));
    let mut recovery = vec![0; image.len()];
    card.seek(SeekFrom::Start(RECOVERY_LBA * SECTOR)).unwrap();
    card.read_exact(&mut recovery).unwrap();
    assert_eq!(recovery, image);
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
    assert!(out.contains("NOT CHECKED: a release statement by release key"), "{}", out);
    assert!(!out.contains("v0.3.0"), "an unchecked tag is not repeated: {}", out);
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
