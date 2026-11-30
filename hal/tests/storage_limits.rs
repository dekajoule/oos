// SPDX-License-Identifier: GPL-2.0-or-later
//! The raw writer checks layout even when callers forget to do it.
use oos_hal::update::{
    card::{Region, RECOVERY_LBA, SECTOR},
    Card,
};
use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
};

#[test]
fn unknown_layout_cannot_be_written() {
    let path: PathBuf = std::env::temp_dir().join(format!("oos-storage-limits-{}", std::process::id()));
    let file = fs::File::create(&path).unwrap();
    file.set_len((RECOVERY_LBA + 8) * SECTOR).unwrap();
    let result = Card::open(&path, true).unwrap().write_image(Region::Recovery, &[7; 512]);
    let mut file = fs::File::open(&path).unwrap();
    file.seek(SeekFrom::Start(RECOVERY_LBA * SECTOR)).unwrap();
    let mut bytes = [0; 512];
    file.read_exact(&mut bytes).unwrap();
    fs::remove_file(path).unwrap();
    assert!(result.is_err());
    assert_eq!(bytes, [0; 512]);
}

#[test]
fn raw_ranges_refuse_overflow_protected_areas_and_selector_neighbours() {
    use oos_hal::update::card::{check_range, BOOT_LBA, IMAGE_MAX};
    let start = BOOT_LBA * SECTOR;
    assert!(check_range("boot", start, 4).is_ok());
    for (off, len) in [(start - 1, 4), (start, 5), (start + 1, 4), (start, 0), (u64::MAX, 4)] {
        assert!(check_range("boot", off, len).is_err());
    }
    for area in ["misc", "uboot", "trust", "parameter", "/rigol/data", "fpga", "data"] {
        assert!(check_range(area, 0, 4).is_err());
    }
    assert!(check_range("recovery", RECOVERY_LBA * SECTOR, IMAGE_MAX).is_ok());
    assert!(check_range("recovery", RECOVERY_LBA * SECTOR, IMAGE_MAX + 1).is_err());
}

#[test]
fn selector_neighbours_survive_and_each_write_rechecks_parm_magic() {
    use oos_hal::{
        target::ACTIVE,
        update::card::{BOOT_LBA, PARM_LBA},
    };
    let path = std::env::temp_dir().join(format!("oos-storage-selector-{}", std::process::id()));
    let mut file = fs::OpenOptions::new().create(true).truncate(true).read(true).write(true).open(&path).unwrap();
    file.set_len((BOOT_LBA + 1) * SECTOR).unwrap();
    let mut parm = format!("PARM {}", ACTIVE.parm_marks.join(" ")).into_bytes();
    parm.resize(1024, 0);
    file.seek(SeekFrom::Start(PARM_LBA * SECTOR)).unwrap();
    file.write_all(&parm).unwrap();
    let mut sector = [0x5a; 512];
    sector[..4].copy_from_slice(b"KRNL");
    file.seek(SeekFrom::Start(BOOT_LBA * SECTOR)).unwrap();
    file.write_all(&sector).unwrap();
    let mut card = Card::open(&path, true).unwrap();
    assert!(card.arm_oos().unwrap());
    sector[..4].copy_from_slice(b"OOSK");
    assert_eq!(card.read(BOOT_LBA, 512).unwrap(), sector);
    assert!(card.write_checked("boot", BOOT_LBA * SECTOR, &[0; 512]).is_err());
    file.seek(SeekFrom::Start(PARM_LBA * SECTOR)).unwrap();
    file.write_all(b"NOPE").unwrap();
    assert!(card.disarm_oos().unwrap_err().contains("PARM magic"));
    assert_eq!(card.read(BOOT_LBA, 512).unwrap(), sector);
    file.seek(SeekFrom::Start(PARM_LBA * SECTOR)).unwrap();
    file.write_all(b"PARM").unwrap();
    assert!(card.disarm_oos().unwrap());
    sector[..4].copy_from_slice(b"KRNL");
    assert_eq!(card.read(BOOT_LBA, 512).unwrap(), sector);
    file.seek(SeekFrom::Start(BOOT_LBA * SECTOR)).unwrap();
    sector[..4].copy_from_slice(&[0xff, 0, 0x0a, 0x42]);
    file.write_all(&sector).unwrap();
    assert_eq!(card.disarm_oos().unwrap_err(), "unknown boot magic [ff, 00, 0a, 42]: left alone");
    assert_eq!(card.read(BOOT_LBA, 512).unwrap(), sector);
    fs::remove_file(path).unwrap();
}
