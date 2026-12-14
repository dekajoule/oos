// SPDX-License-Identifier: GPL-2.0-or-later

//! The live run with `acq.flow` (ADR 0121): batches of the live compression armed ahead, a STOP that finds one, and
//! the cases where none is.

use super::*;

// `acq.flow` (ADR 0121, on by default since ADR 0122). Break it catches: batches of the live compression not armed
// ahead with the switch on, or armed ahead with it off; a STOP that disarms a compressed batch armed ahead (the ring of the last batch
// written again: no raw newest frame for the STOP, no views read again after it) instead of reading it before the
// hold; or a batch armed ahead after a STOP was asked.
#[test]
fn compressed_batches_armed_ahead_keep_the_stop_exact() {
    let model: fn(&mut Model) = |m| (ch(m, &[0]), tdiv(m, 5e-5), m.dots = Dots::Off).0;
    let script: &[(u32, Act)] = &[(14, Act::Hold), (14, Act::FinalRaw), (17, Act::StopView(5e-5, 0.0))];
    for on in [false, true] {
        let switches: &'static [Switch] = if on { &[Switch::Prearm, Switch::Flow] } else { &[Switch::Prearm] };
        let name = if on { "flow-ch1-50us-then-stop" } else { "prearm-only-ch1-50us-then-stop" };
        let case = Case {
            name,
            compress: true,
            model,
            freq_hz: 1e3,
            square: true,
            period_us: Some(1_000),
            passes: 22,
            switches,
            script,
            ..BASE
        };
        let ran = run_case(&case);
        let ahead = ahead_after_read(&ran.trace, &ran.seen, 13);
        let g = lock(&ran.out);
        if !on {
            assert_eq!(ahead, 0, "{}: a compressed batch armed ahead without the switch", name);
            continue;
        }
        assert!(ahead >= 8, "{}: {} passes armed a compressed batch ahead", name, ahead);
        // the STOP: the record kept is the newest frame read raw, and the view after it is read again from the ring
        assert_eq!(g.final_ack, g.final_req, "{}: the final frame request answered", name);
        let raw: Vec<&Frame> = ran.frames.iter().filter(|f| f.reread).collect();
        assert!(raw.iter().any(|f| !f.envelope), "{}: the newest frame read raw at STOP", name);
        let replayed = ran.frames.iter().filter(|f| f.fixed_ti.is_some()).count();
        assert_eq!(replayed, 1, "{}: the view after the STOP read again from the ring", name);
        // nothing armed after the STOP was asked: the pass of the STOP reads the batch armed ahead, the hold follows
        let lines: Vec<&str> = ran.trace.lines().collect();
        let after = &lines[ran.seen[14].events..];
        let arms = after.iter().filter(|l| is_arm(l)).count();
        assert_eq!(arms, 0, "{}: armed after the STOP: {}", name, arms);
    }
}

// Break it catches (ADR 0121, ADR 0122; review of #1159): `acq.flow` off by default, on with `acq.flow = off` or
// `OOS_FLOW=0`, or read from another key; a batch of the live compression armed ahead with the raw read of its newest
// frame still due (the ring it reads again written over) or with the deep measurements' window of it wanted; or a raw
// batch counted as one of the live compression.
#[test]
fn flow_is_on_by_default_and_arms_a_compressed_batch_ahead_only_once_its_ring_is_read() {
    use super::super::plan::{force_flow, prearm_compressed, FLOW_OFF, FLOW_ON};
    use crate::sysconf::fork_text_of as both;
    FLOW_OFF.check_both_files();
    // the rule of the switch the loop reads (`FLOW_ON`), not a copy of it
    let on = |env, conf| FLOW_ON.of(env, &both(conf, ""));
    assert_eq!(on(None, ""), Some(true), "on by default");
    assert_eq!(on(None, "acq.flow = off\n"), Some(false), "off in system.conf");
    assert_eq!(on(Some("0"), ""), Some(false), "off with OOS_FLOW=0");
    assert_eq!(on(Some("1"), "acq.flow = off\n"), Some(true), "the variable wins");
    assert_eq!(on(None, "acq.flow = on\n"), Some(true), "an old line that turned it on keeps it on");
    let mut m = Model::default();
    ch(&mut m, &[0]);
    tdiv(&mut m, 5e-5);
    m.dots = Dots::Off;
    crate::board::policy::compress::force(Some(true));
    let b = super::super::batch_plan(
        &super::super::settings(&m, false),
        &oos_hal::dho::seq::record_geometry(&super::super::settings(&m, false)).unwrap(),
    );
    let p = oos_hal::dho::seq::record_geometry(&b).unwrap();
    assert!(super::super::settings::raw_newest(&b, &p), "50 us/div compresses");
    force_flow(Some(true));
    assert!(prearm_compressed(&b, &p, false, None) && !prearm_compressed(&b, &p, true, None), "the raw read due");
    let raw = oos_hal::dho::seq::Settings { compress: 1, ..b.clone() };
    assert!(!prearm_compressed(&raw, &p, false, None), "a raw batch keeps the rule of acq.prearm");
    force_flow(Some(false));
    assert!(!prearm_compressed(&b, &p, false, None), "the switch off");
    force_flow(None);
    crate::board::policy::compress::force(None);
}

/// The passes before `until` whose batch read (a play) was followed by an arm in the same pass: a batch armed ahead.
fn ahead_after_read(trace: &str, seen: &[Seen], until: usize) -> usize {
    let lines: Vec<&str> = trace.lines().collect();
    (1..until)
        .filter(|&k| {
            let p = &lines[seen[k - 1].events..seen[k].events];
            p.iter().rposition(|l| l.starts_with("Played")).is_some_and(|r| p[r..].iter().any(|l| is_arm(l)))
        })
        .count()
}

// Break it catches (`acq.flow`, ADR 0121; review of #1142): a STOP published with new settings while a batch of the
// live compression is armed ahead (`Armed::compressed_ahead` without its stamp) taken for one to read first, so the
// pass reads a batch of the new settings and arms after the STOP; or a batch of the live compression armed ahead in the
// Normal sweep, where a STOP that finds its trigger missing disarms it and gives up the ring of the batch before.
#[test]
fn a_stop_with_new_settings_reads_no_batch_of_them() {
    let stop_with_edit: &[(u32, Act)] = &[(14, Act::Hold), (14, Act::FinalRaw), (14, Act::Edit(|m| tdiv(m, 1e-4)))];
    let base = Case {
        compress: true,
        freq_hz: 1e3,
        square: true,
        period_us: Some(1_000),
        passes: 18,
        switches: &[Switch::Prearm, Switch::Flow],
        ..BASE
    };
    let auto = Case {
        name: "flow-ch1-50us-stop-with-edit",
        model: |m| (ch(m, &[0]), tdiv(m, 5e-5), m.dots = Dots::Off).0,
        script: stop_with_edit,
        ..base
    };
    let ran = run_case(&auto);
    let ahead = ahead_after_read(&ran.trace, &ran.seen, 14);
    assert!(ahead >= 8, "{}: {} passes armed a compressed batch ahead", auto.name, ahead);
    // the pass of the STOP (the edit's new stamp cuts the wait of the pass it comes in) and after it: the batch armed
    // ahead disarmed, nothing armed, no batch read; nor, as ADR 0121 says, the raw final frame of the record before,
    // whose ring the disarm gave up
    let lines: Vec<&str> = ran.trace.lines().collect();
    let after = &lines[ran.seen[13].events..];
    assert_eq!(after.iter().filter(|l| is_arm(l)).count(), 0, "{}: armed after the STOP", auto.name);
    let plays = after.iter().filter(|l| l.starts_with("Played")).count();
    assert_eq!(plays, 0, "{}: a batch of the new settings or the ring given up read after the STOP", auto.name);
    let g = lock(&ran.out);
    assert_eq!(g.final_ack, g.final_req, "{}: the final frame request answered", auto.name);
    drop(g);
    // the Normal sweep: no batch of the live compression armed ahead
    let normal = Case {
        name: "flow-ch1-50us-normal",
        model: |m| (ch(m, &[0]), tdiv(m, 5e-5), m.dots = Dots::Off, m.trig_mode = TrigMode::Normal).0,
        script: &[],
        passes: 14,
        ..base
    };
    let ran = run_case(&normal);
    assert_eq!(ahead_after_read(&ran.trace, &ran.seen, 14), 0, "{}: armed ahead", normal.name);
}
