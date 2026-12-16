// SPDX-License-Identifier: GPL-2.0-or-later
//! The Track cursor on a record of minimum and maximum points in turn reads the line between them.

use super::super::*;

const RAMP_PER_POINT: f32 = 0.01;
const HALF_SPAN: f32 = 0.1;

fn ramp(i: usize) -> f32 {
    i as f32 * RAMP_PER_POINT
}

fn pair_ui(pairs: bool) -> Ui {
    let mut ui = crate::ui::testkit::demo_ui();
    let mut record = Ui::blank_record();
    record.dt = 1e-9;
    record.t0 = 0.0;
    record.pairs = pairs;
    record.ch[0] = (0..200).map(|i| ramp(i) + if i % 2 == 0 { -HALF_SPAN } else { HALF_SPAN }).collect();
    ui.last[0] = Some(record);
    ui.m.ch[0].on = true;
    ui
}

#[test]
fn track_cursor_reads_the_pair_mean_of_a_rising_ramp() {
    let ui = pair_ui(true);
    let mut previous = f32::NEG_INFINITY;
    for k in 0..190 {
        let t = k as f64 * 1e-9;
        let v = ui.wave_at_source(WaveId::Ch(0), t).expect("inside the record");
        let line = ramp(k);
        assert!((v - line).abs() <= HALF_SPAN, "point {k}: {v} is not within the pair span of {line}");
        assert!(v >= previous, "point {k}: {v} fell below {previous}");
        previous = v;
    }
}

#[test]
fn track_cursor_on_a_plain_record_still_interpolates_between_points() {
    let ui = pair_ui(false);
    assert_eq!(ui.wave_at_source(WaveId::Ch(0), 0.5e-9).map(|v| (v * 1e4).round()), Some(50.0));
}
