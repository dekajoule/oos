// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The start of a self-calibration in the acquisition loop: the selection it resolves and the tables it measures
//! against, on the simulated unit with a temporary calibration folder.

use crate::board::lock;
use crate::model::Model;

/// A self-calibration reads the tables again from the selection it resolves at its start when another publication
/// changed it since the loop read them, or when it is not followed; it measures against that set and is based on it.
/// Break it catches: a run on the tables the loop started with, whose result `publish` refuses only after the whole
/// run, or one measured against another set than the one it names.
#[test]
fn a_self_cal_reads_the_tables_again_when_the_selection_changed_since_the_loop_started() {
    use oos_hal::dho::calfile::{self, Selected};
    use oos_hal::dho::sim::{unit, Scene, View};
    let root = std::env::temp_dir().join(format!("oos-hw-calstart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (oos, factory) = (root.join("oos"), root.join("factory"));
    std::fs::create_dir_all(&oos).unwrap();
    let (oos, factory) = (oos.to_str().unwrap(), factory.to_str().unwrap());
    oos_hal::dho::madeup::write(factory).unwrap();
    let mut m = Model::default();
    m.ch[0].on = true;
    let want = super::settings(&m, false);
    let p = oos_hal::dho::seq::State::handover(want.mask, None).configure(&want, None, None).unwrap().1;
    let cal = std::array::from_fn(|c| (want.ch[c].scale, want.ch[c].offset));
    let view = View { cal, dot_fs: p.dot_fs as i128, pre: p.pre, post: p.post };
    let scene = Scene { volts: Box::new(|_, _| 0.0), la: None, first_fs: 0, period_fs: None, auto_fs: None, view };
    let (_u, bar, c2h, clock) = unit(scene);
    let lines = oos_hal::dho::lines::Recorded::default();
    let hw = super::port::Hw { bar, c2h, afe: None, lines, clock, port: super::liverun::SimPort(None) };
    let out = crate::board::HwShared::default();
    let mut l = super::Loop::new(hw, want.mask, false, factory.into(), out.clone());
    // the loop's start with the test's folder: no record, the factory's tables
    l.oos_dir = oos.into();
    l.use_cal(super::load_cal(oos, factory));
    assert_eq!(l.cal_sel, Selected::Legacy);
    let factory_adc = l.cal_adc.as_ref().unwrap().payload().to_vec();
    // nothing changed: the tables in use stay, nothing on the status line
    lock(&out).status = "configured".into();
    assert_eq!(l.cal_resolve(), Selected::Legacy);
    assert_eq!(lock(&out).status, "configured");
    // another publisher's set after the loop started
    let other = vec![9u8; factory_adc.len()];
    calfile::publish(oos, factory, &[("cal_adc.hex", &other)], calfile::now(), Selected::Legacy).unwrap();
    assert_eq!(l.cal_resolve(), Selected::Set(1), "the run is based on the selection resolved at its start");
    assert_eq!(l.cal_adc.as_ref().unwrap().payload(), &other[..], "and measures against its tables");
    assert!(l.cal.is_some() && l.cal_sel == Selected::Set(1));
    let status = lock(&out).status.clone();
    assert!(status.starts_with("self-cal: calibration tables read again from ") && status.ends_with("set-0001"));
    // a result based on it is published, not refused as stale
    let mine = vec![7u8; other.len()];
    let set = calfile::publish(oos, factory, &[("cal_adc.hex", &mine)], calfile::now(), l.cal_sel).unwrap();
    assert_eq!(set.set, 2);
    // a selection that is not followed (its set lost a file): the tables are read again from the earlier files, the
    // warning is shown again, also at the next start when the tables in use are already those files
    l.use_cal(super::load_cal(oos, factory));
    std::fs::remove_file(root.join("oos/set-0002/cal_adc.hex")).unwrap();
    for _ in 0..2 {
        lock(&out).status.clear();
        assert_eq!(l.cal_resolve(), Selected::Legacy);
        assert_eq!(l.cal_adc.as_ref().unwrap().payload(), &factory_adc[..], "the factory's file here");
        let status = lock(&out).status.clone();
        assert!(status.contains("calibration selection rejected: set-0002 not complete"), "{status}");
    }
    // the run itself (no front-end bus here: it ends at once) goes through the same start
    l.calibrate(&[0], false, false);
    assert!(lock(&out).cal_result.take().is_some_and(|r| r.is_err_and(|e| e.contains("AFE bus"))));
    let _ = std::fs::remove_dir_all(&root);
}

/// The acquisition loop starts without knowing the ADC mode. Break it catches: `Loop::new` taking the mode of `app_mask`
/// for the ADC's, which leaves CH1 with the core offsets of the channel set before a restart.
#[test]
fn the_loop_starts_with_the_adc_mode_unknown() {
    use oos_hal::dho::sim::{unit, Scene, View};
    let view = View { cal: [(1.0, 0.0); 4], dot_fs: 1, pre: 0, post: 1 };
    let scene = Scene { volts: Box::new(|_, _| 0.0), la: None, first_fs: 0, period_fs: None, auto_fs: None, view };
    let (_u, bar, c2h, clock) = unit(scene);
    let lines = oos_hal::dho::lines::Recorded::default();
    let hw = super::port::Hw { bar, c2h, afe: None, lines, clock, port: super::liverun::SimPort(None) };
    let l = super::Loop::new(hw, 1, false, "/nonexistent".into(), crate::board::HwShared::default());
    assert!(!l.state.mode_known);
}
