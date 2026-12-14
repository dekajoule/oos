// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The calibration set (self-cal.md 7.3) on a temporary folder with synthetic payloads: the shared check, the legacy
//! flat files, a publication, and a publication cut at every step that changes the card.

// the DHO's made-up calibration set (`madeup::file`), built for that family's tests only
#![cfg(oos_board = "dho")]

use super::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const STAMP: Stamp = (2026, 12, 6, 10, 0, 0);

/// A temporary OOS directory (`oos`, with the flat files of an older release) and a factory directory.
struct Unit(PathBuf, String, String);

impl Unit {
    fn new(case: &str, flat: bool) -> Unit {
        let root = std::env::temp_dir().join(format!("oos-calset-{case}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("oos")).unwrap();
        std::fs::create_dir_all(root.join("factory/default")).unwrap();
        for (name, p) in crate::dho::madeup::payloads([0, 1, 2, 3]) {
            std::fs::write(root.join("factory").join(name), build(&p, crate::dho::madeup::STAMP)).unwrap();
        }
        let (oos, factory) = (root.join("oos"), root.join("factory"));
        let u = Unit(root, oos.to_str().unwrap().into(), factory.to_str().unwrap().into());
        if flat {
            u.write_flat("cal_adc.hex", &[5; 0x738]);
            u.write_flat("cal_afe_zero.hex", &[5; 320]);
            let vertical = crate::dho::madeup::file([1, 0, 2, 3], "cal_vertical.hex");
            std::fs::write(u.0.join("oos/cal_vertical.hex"), vertical).unwrap();
        }
        u
    }

    fn write_flat(&self, name: &str, payload: &[u8]) {
        std::fs::write(self.0.join("oos").join(name), build(payload, (2026, 11, 1, 0, 0, 0))).unwrap();
    }

    fn oos(&self) -> &str {
        &self.1
    }

    fn factory(&self) -> &str {
        &self.2
    }

    /// What a reader starting now finds for each file of the set.
    fn read(&self) -> Vec<Vec<u8>> {
        let got: Vec<_> =
            SET_FILES.iter().map(|n| current(n, self.oos(), self.factory()).expect("a valid copy").0).collect();
        // the readers themselves agree
        let own = own_dir(self.oos());
        let adc = crate::dho::adc::CalAdc::load_from(&own, self.factory()).unwrap();
        assert_eq!(adc.payload(), parse(&got[0]).unwrap());
        let (_, from) = crate::dho::afe::Cal::load_with(&own, self.factory()).unwrap();
        for (name, dir) in from {
            if SET_FILES.contains(&name.as_str()) {
                assert!(dir == own || dir == self.factory(), "{name} from {dir}");
            }
        }
        got
    }

    /// Every file of the top of `oos` but the record: the flat files an older release reads.
    fn flat(&self) -> BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(self.oos())
            .unwrap()
            .flatten()
            .filter(|e| e.file_type().unwrap().is_file())
            .map(|e| (e.file_name().into_string().unwrap(), std::fs::read(e.path()).unwrap()))
            .filter(|(n, _)| !n.starts_with(RECORD) && n != LOCK)
            .collect()
    }

    fn sets(&self) -> Vec<String> {
        let mut v: Vec<_> = std::fs::read_dir(self.oos())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .filter(|n| n.starts_with("set-"))
            .collect();
        v.sort();
        v
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The results of round `r`: new ADC and AFE zero payloads; the vertical file completes the set.
fn results(r: u8) -> [(&'static str, Vec<u8>); 2] {
    [("cal_adc.hex", vec![r; 0x738]), ("cal_afe_zero.hex", vec![r; 320])]
}

fn run(u: &Unit, r: u8, at: &mut dyn FnMut(&str) -> std::io::Result<()>) -> Result<Published, Failed> {
    let res = results(r);
    let new: Vec<(&str, &[u8])> = res.iter().map(|(n, p)| (*n, p.as_slice())).collect();
    publish_with(u.oos(), u.factory(), &new, STAMP, selection(u.oos()).selected, at)
}

/// The set a reader must find after round `r` completed on top of `before`.
fn expected(before: &[Vec<u8>], r: u8) -> Vec<Vec<u8>> {
    let res = results(r);
    SET_FILES
        .iter()
        .zip(before)
        .map(|(n, b)| res.iter().find(|x| x.0 == *n).map_or(b.clone(), |(_, p)| build(p, STAMP)))
        .collect()
}

/// The steps of a publication, in order.
fn steps() -> Vec<String> {
    let u = Unit::new("steps", true);
    let mut seen = Vec::new();
    run(&u, 1, &mut |s| {
        seen.push(s.to_string());
        Ok(())
    })
    .unwrap();
    seen
}

fn cut(step: &str) -> impl FnMut(&str) -> std::io::Result<()> + '_ {
    move |s| if s == step { Err(std::io::Error::other("power cut")) } else { Ok(()) }
}

/// What a power cut before `step` may also lose: data and directory entries not yet synced.
fn lose_unsynced(u: &Unit, step: &str, record_before: Option<&[u8]>) {
    let oos = Path::new(u.oos());
    let newest = u.sets().pop().map(|s| oos.join(s));
    if let Some(name) = step.strip_prefix("fsync-").filter(|n| SET_FILES.contains(n)) {
        let p = newest.unwrap().join(name);
        let b = std::fs::read(&p).unwrap();
        std::fs::write(&p, &b[..b.len() / 2]).unwrap();
    } else if matches!(step, "fsync-set" | "fsync-dir") {
        let _ = std::fs::remove_file(newest.unwrap().join(SET_FILES[2]));
    } else if step == "record-fsync" {
        std::fs::write(oos.join(format!("{RECORD}.new")), b"se").unwrap();
    } else if step == "record-dir-fsync" {
        // the rename did not reach the card: the record before
        match record_before {
            Some(b) => std::fs::write(oos.join(RECORD), b).unwrap(),
            None => std::fs::remove_file(oos.join(RECORD)).unwrap(),
        }
    }
}

#[test]
fn the_shared_check() {
    let ok = |n: &str, p: &[u8]| check(n, &build(p, STAMP));
    for (name, p) in crate::dho::madeup::payloads([0, 1, 2, 3]) {
        assert_eq!(ok(name, &p), Ok(()), "{name}");
    }
    assert!(ok("cal_adc.hex", &[0; 0x737]).is_err() && ok("cal_adc.hex", &[0; 0x739]).is_err());
    assert!(ok("cal_afe_zero.hex", &[0; 319]).is_err() && ok("cal_lsb.hex", &[0; 127]).is_err());
    let mut bad = build(&[0; 0x738], STAMP);
    bad[40] ^= 1;
    assert!(check("cal_adc.hex", &bad).unwrap_err().contains("PayloadCrc"));
    // bytes after the payload: no CRC covers them, and the vertical reader would take its record size from them
    let mut long = crate::dho::madeup::file([0, 1, 2, 3], "cal_vertical.hex");
    long.extend([0xee; 8]);
    assert!(check("cal_vertical.hex", &long).unwrap_err().contains("8 bytes after the payload"));
    // a vertical file whose records hold garbage: keys out of order, codes out of range
    assert!(ok("cal_vertical.hex", &vec![1; 4 * 801 * 56]).unwrap_err().contains("gain code"));
    assert!(ok("cal_vertical.hex", &vec![0; 4 * 801 * 56]).unwrap_err().contains("keys"));
    assert!(ok("cal_vertical.hex", &[0; 56]).is_err());
}

#[test]
fn legacy_flat_files_load_as_before() {
    let u = Unit::new("legacy", true);
    let sel = selection(u.oos());
    assert_eq!((sel.selected, sel.dir.as_str(), sel.note), (Selected::Legacy, u.oos(), None));
    for name in SET_FILES {
        let (b, from) = current(name, u.oos(), u.factory()).unwrap();
        assert_eq!((b, from.as_str()), (std::fs::read(Path::new(u.oos()).join(name)).unwrap(), u.oos()));
    }
    // each flat file on its own, as before: a broken one gives way to the factory copy
    std::fs::write(Path::new(u.oos()).join("cal_afe_zero.hex"), b"broken").unwrap();
    assert_eq!(current("cal_afe_zero.hex", u.oos(), u.factory()).unwrap().1, u.factory());
    assert_eq!(current("cal_adc.hex", u.oos(), u.factory()).unwrap().1, u.oos());
    u.read();
}

#[test]
fn a_publication_selects_one_complete_durable_set_and_leaves_the_flat_files() {
    let u = Unit::new("publish", true);
    let (flat, before) = (u.flat(), u.read());
    let mut seen = Vec::new();
    let p = run(&u, 1, &mut |s| {
        seen.push(s.to_string());
        Ok(())
    })
    .unwrap();
    // every file and folder synced before the record, the record synced and its folder last
    let at = |s: &str| seen.iter().position(|x| x == s).unwrap_or_else(|| panic!("{s} missing"));
    for name in SET_FILES {
        assert!(at(&format!("write-{name}")) < at(&format!("fsync-{name}")));
        assert!(at(&format!("fsync-{name}")) < at("fsync-set"));
    }
    let order = ["fsync-set", "fsync-dir", "read-back", "record-write", "record-fsync", "record-rename"];
    assert!(order.windows(2).all(|w| at(w[0]) < at(w[1])));
    assert_eq!(seen.last().unwrap(), "record-dir-fsync");
    assert_eq!((p.set, p.new.clone()), (1, vec!["cal_adc.hex", "cal_afe_zero.hex"]));
    assert_eq!(p.kept, vec![("cal_vertical.hex", u.oos().to_string())]);
    assert_eq!(std::fs::read_to_string(Path::new(u.oos()).join(RECORD)).unwrap(), "set-0001\n");
    let sel = selection(u.oos());
    assert_eq!((sel.selected, sel.dir.as_str()), (Selected::Set(1), p.dir.as_str()));
    assert_eq!(u.read(), expected(&before, 1));
    assert_eq!(u.flat(), flat, "the flat files of older releases are never written");
    assert!(!Path::new(u.oos()).join(format!("{RECORD}.new")).exists());
}

#[test]
fn the_first_publication_completes_the_set_from_the_factory_files() {
    let u = Unit::new("first", false);
    let before = u.read();
    let p = run(&u, 1, &mut |_| Ok(())).unwrap();
    assert_eq!(p.kept, vec![("cal_vertical.hex", u.factory().to_string())]);
    assert_eq!(u.read(), expected(&before, 1));
    assert!(u.flat().is_empty(), "no flat file made");
}

/// A power cut before every step that changes the card, with and without the loss of what was not yet synced: a new
/// reader finds the set before or the new one, never a mix; the next publication, cut there again, then one that
/// completes, end with the newest set selected; the flat files stay as they are.
#[test]
fn a_cut_publication_leaves_the_set_before_or_the_new_one() {
    for step in steps() {
        for lose in [false, true] {
            for flat in [true, false] {
                let u = Unit::new(&format!("cut-{step}-{lose}-{flat}"), flat);
                let (files, before) = (u.flat(), u.read());
                // a first set, so a cut also has a record before it
                run(&u, 1, &mut |_| Ok(())).unwrap();
                let one = u.read();
                let record = std::fs::read(Path::new(u.oos()).join(RECORD)).ok();
                let failed = run(&u, 2, &mut cut(&step)).unwrap_err();
                if lose {
                    lose_unsynced(&u, &step, record.as_deref());
                }
                let two = expected(&one, 2);
                let now = u.read();
                assert!(now == one || now == two, "{step} lose={lose}: a mix of sets");
                let committed = step == "record-dir-fsync" && !lose;
                assert_eq!(now == two, committed, "{step} lose={lose}");
                // the failure says what stays selected
                let want = if step == "record-dir-fsync" { Selected::Set(2) } else { Selected::Set(1) };
                assert_eq!(failed.selected.selected, want, "{step}: {failed}");
                assert!(failed.to_string().contains("selected: calibration set"), "{failed}");
                // cut again at the same place, then a publication that completes
                let base = u.read();
                run(&u, 3, &mut cut(&step)).unwrap_err();
                let now = u.read();
                assert!(now == base || now == expected(&base, 3), "{step} lose={lose}: a mix after the second cut");
                let base = u.read();
                let p = run(&u, 4, &mut |_| Ok(())).unwrap();
                assert_eq!(u.read(), expected(&base, 4), "{step} lose={lose}");
                assert_eq!(selection(u.oos()).selected, Selected::Set(p.set));
                assert_eq!(u.flat(), files, "{step}: the flat files changed");
                assert_ne!(before, u.read());
                // only the selected set and the one before it are left
                assert_eq!(u.sets().len(), 2, "{step}: {:?}", u.sets());
            }
        }
    }
}

#[test]
fn a_record_naming_a_set_that_is_not_complete_is_not_followed() {
    let u = Unit::new("broken", true);
    let p = run(&u, 1, &mut |_| Ok(())).unwrap();
    std::fs::write(Path::new(&p.dir).join("cal_vertical.hex"), b"lost").unwrap();
    let sel = selection(u.oos());
    assert_eq!(sel.selected, Selected::Legacy);
    assert!(sel.note.unwrap().contains("set-0001 not complete"));
    std::fs::write(Path::new(u.oos()).join(RECORD), "../set-0001\n").unwrap();
    assert!(selection(u.oos()).note.unwrap().contains("no set name"));
    // the next publication takes a number above every folder
    assert_eq!(run(&u, 2, &mut |_| Ok(())).unwrap().set, 2);
}

#[test]
fn nothing_is_written_for_results_that_fail_the_check_or_a_foreign_file() {
    let u = Unit::new("refused", true);
    let flat = u.flat();
    let short = [0u8; 10];
    for new in [[("cal_adc.hex", &short[..])], [("cal_lsb.hex", &[0u8; 128][..])]] {
        assert!(publish_with(u.oos(), u.factory(), &new, STAMP, Selected::Legacy, &mut |_| Ok(())).is_err());
    }
    assert!(publish_with(u.oos(), u.factory(), &[], STAMP, Selected::Legacy, &mut |_| Ok(())).is_err());
    assert!(u.sets().is_empty() && u.flat() == flat);
    let new = [("cal_adc.hex", &[0u8; 0x738][..])];
    assert!(publish("/rigol/data", u.factory(), &new, STAMP, Selected::Legacy).is_err());
}

#[test]
fn one_publication_at_a_time() {
    let u = Unit::new("lock", true);
    run(&u, 1, &mut |_| Ok(())).unwrap();
    let held = std::fs::File::open(Path::new(u.oos()).join(LOCK)).unwrap();
    held.lock().unwrap();
    let busy = run(&u, 2, &mut |_| Ok(())).unwrap_err();
    assert!(busy.error.contains("another calibration publication"), "{busy}");
    assert_eq!(busy.selected.selected, Selected::Set(1));
    assert_eq!(u.sets(), ["set-0001"]);
    held.unlock().unwrap();
    assert_eq!(run(&u, 2, &mut |_| Ok(())).unwrap().set, 2);
}

/// Results whose tables were read from a selection another publication has replaced since are not published; a set
/// removed after a reader resolved it is not filled in from the factory files.
#[test]
fn a_changed_selection_is_not_overwritten_and_a_set_is_read_whole() {
    let u = Unit::new("stale", true);
    let new = [("cal_adc.hex", &[9u8; 0x738][..])];
    run(&u, 1, &mut |_| Ok(())).unwrap();
    let stale = publish_with(u.oos(), u.factory(), &new, STAMP, Selected::Legacy, &mut |_| Ok(())).unwrap_err();
    assert!(stale.error.contains("changed the selection"), "{stale}");
    assert_eq!((stale.selected.selected, u.sets().len()), (Selected::Set(1), 1));
    let own = own_dir(u.oos());
    std::fs::remove_dir_all(&own).unwrap();
    for name in SET_FILES {
        assert_eq!(current_in(name, &own, u.factory()), None, "{name}");
    }
    assert_eq!(current_in("cal_lsb.hex", &own, u.factory()).unwrap().1, u.factory());
}
