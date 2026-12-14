// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `reconcile`: the state against what `recovery` holds at an ordinary start, and `leave`.

use super::*;
use crate::update::reconcile::{leave, recovery};

const B2: &str = "20261105-170000 kernel x";

/// `recovery` held image 1 by hand, an update installed image 2 (build `B2`) and confirmed it.
fn confirmed(name: &str) -> Fake {
    let f = Fake::new(name, Some(1));
    install(&mut f.card(), &f.state(), &package(2, B2), &[pk()], &RUN).unwrap();
    assert!(confirm(&f.state(), None).unwrap());
    f
}

fn check(f: &Fake) -> Option<String> {
    recovery(&mut f.card(), &f.state()).unwrap()
}

#[test]
fn the_tracked_build_written_again_is_known_from_its_header() {
    let f = confirmed("rc-header");
    let before = f.st();
    assert!(before.recovery_id.is_some(), "the install records the loader id of what it wrote");
    // an installer wrote the same build again, with other bytes outside the loader's id: the start reads the header
    // only, and the build stays tracked
    let mut again = bootimg(2);
    again[1000] = 1;
    assert_eq!(check_image(&again).unwrap().id, check_image(&bootimg(2)).unwrap().id);
    f.poke(RECOVERY_LBA, &again);
    assert_eq!(check(&f), None);
    assert_eq!(f.st(), before);
}

#[test]
fn an_image_written_outside_an_update_is_untracked() {
    let f = confirmed("rc-other");
    // the install from the stock system writes another build; the state on /oos does not learn of it
    f.poke(RECOVERY_LBA, &bootimg(3));
    let m = check(&f).expect("a message for the log");
    assert!(m.contains("no longer holds build 20261105-170000") && m.contains("untracked"), "{}", m);
    let st = f.st();
    assert_eq!((st.current, st.recovery_id), (None, None));
    assert!(st.previous.is_some(), "the rollback image stays: a rollback checks the slot's SHA-256 first");
    assert_eq!(st.event, m);
    assert_eq!(check(&f), None, "once is enough");
    assert_eq!(f.region(Region::Recovery), bootimg(3), "only the state is written");
    // an older build needs no --downgrade over the untracked image, and the untracked image is kept for rollback
    install(&mut f.card(), &f.state(), &package(4, "20261101-090000"), &[pk()], &RUN).unwrap();
    assert!(f.st().previous.unwrap().build.starts_with("untracked-"));
    assert_eq!(f.region(Region::Slot), bootimg(3));
}

#[test]
fn an_open_trial_or_kexec_install_is_left_to_its_own_check() {
    let f = Fake::new("rc-trial", Some(1));
    install(&mut f.card(), &f.state(), &package(2, B2), &[pk()], &RUN).unwrap();
    f.poke(RECOVERY_LBA, &bootimg(3));
    let before = f.st();
    assert_eq!(check(&f), None, "boot_started compares the running build with the trial");
    assert_eq!(f.st(), before);
    let f = confirmed("rc-kexec");
    let mut st = f.st();
    st.kexec = Some("20261106-090000".into());
    st.save(&f.state()).unwrap();
    f.poke(RECOVERY_LBA, &bootimg(3));
    assert_eq!(check(&f), None);
    assert_eq!(f.st(), st);
    // a staged candidate alone (its kexec mark already gone) is the kexec reconciliation's too
    let mut st = f.st();
    st.kexec = None;
    st.staged = Some(Entry { build: "20261106-090000".into(), sha256: [5; 32], len: 2048, release: None });
    st.save(&f.state()).unwrap();
    assert_eq!(check(&f), None);
    assert_eq!(f.st(), st);
}

/// A rollback whose state save did not happen: `recovery` already holds the previous image.
#[test]
fn a_rollback_cut_before_its_state_save_is_completed() {
    let f = Fake::new("rc-rollback", Some(1));
    install(&mut f.card(), &f.state(), &package(2, B2), &[pk()], &RUN).unwrap();
    assert_eq!(boot_started(&f.state(), Some(B2)).unwrap(), Boot::Trial(1));
    let mut st = f.st();
    st.event = format!("{}20261105-170000 to untracked", ROLLING_BACK);
    st.save(&f.state()).unwrap();
    // cut before the write: nothing to complete, the trial still rolls back by itself
    let m = check(&f).unwrap();
    assert!(m.contains("rollback cut before it replaced build 20261105-170000"), "{}", m);
    assert_eq!(f.st().trial, Some(1));
    // cut after the write
    st.save(&f.state()).unwrap();
    f.poke(RECOVERY_LBA, &bootimg(1));
    let m = check(&f).unwrap();
    assert!(m.contains("holds the rollback image"), "{}", m);
    let st = f.st();
    assert_eq!(st.current, st.previous);
    assert_eq!(st.trial, None);
    // the start of the restored build is no trial start, and the next check reads only the header
    assert_eq!(boot_started(&f.state(), Some("anything")).unwrap(), Boot::NoTrial);
    assert_eq!(check(&f), None);
}

#[test]
fn a_cut_rollback_over_something_else_stays_repeatable() {
    let f = confirmed("rc-cut-other");
    let mut st = f.st();
    st.event = format!("{}20261105-170000 to untracked", ROLLING_BACK);
    st.save(&f.state()).unwrap();
    f.poke(RECOVERY_LBA, &bootimg(3));
    assert_eq!(check(&f), None);
    assert_eq!(f.st(), st);
}

/// A state from before the loader id was recorded: the first start hashes `recovery` once.
#[test]
fn a_state_without_the_loader_id_is_checked_by_hash_once() {
    let f = confirmed("rc-old-state");
    let mut st = f.st();
    let id = st.recovery_id.take();
    st.save(&f.state()).unwrap();
    assert_eq!(check(&f), None);
    assert_eq!(f.st().recovery_id, id, "recorded for the next starts");
    // without it the same build written again with other bytes is another image
    st.save(&f.state()).unwrap();
    let mut again = bootimg(2);
    again[1000] = 1;
    f.poke(RECOVERY_LBA, &again);
    assert!(check(&f).unwrap().contains("untracked"));
}

#[test]
fn leave_clears_the_tracking_only_without_an_open_update() {
    let f = Fake::new("rc-leave", Some(1));
    install(&mut f.card(), &f.state(), &package(2, B2), &[pk()], &RUN).unwrap();
    assert!(leave(&f.state()).unwrap_err().contains("on trial"));
    assert!(confirm(&f.state(), None).unwrap());
    set_mode(&f.state(), true).unwrap();
    // a staging cut earlier left its claim on the slot
    let mut st = f.st();
    st.slot_owned = true;
    st.save(&f.state()).unwrap();
    let (magic, rec, slot) = (f.magic(), f.region(Region::Recovery), f.region(Region::Slot));
    assert!(leave(&f.state()).unwrap(), "returns the boot mode");
    let st = f.st();
    assert_eq!((st.current, st.previous, st.recovery_id), (None, None, None));
    assert!(st.persist);
    assert!(!st.slot_owned, "what is in the slot then is not OOS's to overwrite");
    assert_eq!((f.magic(), f.region(Region::Recovery), f.region(Region::Slot)), (magic, rec, slot));
    // and the next start has nothing to check
    assert_eq!(check(&f), None);
}

#[test]
fn leave_waits_for_a_kexec_install_and_a_cut_write() {
    let f = confirmed("rc-leave-open");
    let open = f.st();
    let staged = Entry { build: "20261106-090000".into(), sha256: [5; 32], len: 2048, release: None };
    let cases = [
        (State { kexec: Some("20261106-090000".into()), ..open.clone() }, "kexec"),
        (State { staged: Some(staged), ..open.clone() }, "kexec"),
        (State { event: format!("{}20261105-170000 to untracked", ROLLING_BACK), ..open.clone() }, "cut write"),
        (State { event: SLOT_WRITING.into(), ..open.clone() }, "cut write"),
    ];
    for (st, why) in cases {
        st.save(&f.state()).unwrap();
        let e = leave(&f.state()).unwrap_err();
        assert!(e.contains(why), "{}", e);
        assert_eq!(f.st(), st, "nothing forgotten");
    }
}

#[test]
fn a_rollback_records_the_loader_id_of_what_it_wrote() {
    let f = Fake::new("rc-rollback-id", Some(1));
    install(&mut f.card(), &f.state(), &package(2, B2), &[pk()], &RUN).unwrap();
    assert!(rollback(&mut f.card(), &f.state(), "test", true, None).unwrap().written);
    let id = check_image(&bootimg(1)).unwrap().id;
    assert_eq!(f.st().recovery_id, Some((id, hash::sha256(&bootimg(1)))));
    assert_eq!(check(&f), None);
}

/// A rollback repeated after a cut between its write and its state save finishes it: the next start reads the header
/// only and reports nothing.
#[test]
fn a_repeated_rollback_finishes_the_cut_one() {
    let f = Fake::new("rc-rollback-repeat", Some(1));
    install(&mut f.card(), &f.state(), &package(2, B2), &[pk()], &RUN).unwrap();
    let mut st = f.st();
    st.event = format!("{}20261105-170000 to untracked", ROLLING_BACK);
    st.save(&f.state()).unwrap();
    f.poke(RECOVERY_LBA, &bootimg(1));
    assert!(!rollback(&mut f.card(), &f.state(), "by hand", true, None).unwrap().written);
    let st = f.st();
    assert!(st.event.starts_with("rolled back to"), "{}", st.event);
    assert_eq!(st.recovery_id, Some((check_image(&bootimg(1)).unwrap().id, hash::sha256(&bootimg(1)))));
    assert_eq!(check(&f), None);
}

/// A rollback by hand of a confirmed build, cut before its write: the start reports it, and it stays open for `leave`.
#[test]
fn a_reported_cut_rollback_stays_open_for_leave() {
    let f = confirmed("rc-cut-leave");
    let mut st = f.st();
    st.event = format!("{}20261105-170000 to untracked", ROLLING_BACK);
    st.save(&f.state()).unwrap();
    assert!(check(&f).unwrap().contains("rollback cut before it replaced build"));
    assert_eq!(f.st().trial, None);
    let e = leave(&f.state()).unwrap_err();
    assert!(e.contains("cut write"), "{}", e);
    assert!(f.st().current.is_some() && f.st().previous.is_some());
}
