// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use std::time::{Duration, Instant};

// A hang guard for completion events, not a measurement speed requirement.
const HANG: Duration = Duration::from_secs(60);

fn native(count: usize) -> Ui {
    let mut ui = Ui::new(Source::Demo { t: 0.0 });
    ui.m.run = RunState::Stop;
    ui.m.ch.iter_mut().enumerate().for_each(|(c, ch)| ch.on = c == 0);
    ui.m.meas = vec![(Meas::Vpp, WaveId::Ch(0))];
    ui.m.meas2.clear();
    ui.m.meas_full_record = true;
    let values: Vec<f32> = (0..count).map(|k| if k % 40 < 20 { -0.25 } else { 0.25 }).collect();
    let basic = crate::board::BasicStats::of(&values);
    let frame = Arc::new(crate::board::Frame {
        seq: 1,
        dt: 1e-9,
        pre: count / 2,
        ch: [values, Vec::new(), Vec::new(), Vec::new()],
        basic: [basic, Default::default(), Default::default(), Default::default()],
        ..Default::default()
    });
    let mut record = crate::wave::to_record(&frame, &ui.m, 3600, count as f64 * 1e-9, -(count as f64) * 0.5e-9);
    // A physical origin away from trigger zero catches timestamp/gate errors.
    record.raw.as_mut().unwrap().t0 = 0.01 + record.raw.as_ref().unwrap().i0 as f64 * frame.dt;
    ui.last[0] = Some(record);
    ui
}

fn wait(ui: &mut Ui) -> (Arc<oos_dsp::measure::Analysis>, f64) {
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < HANG, "CH measurement never became available");
        ui.poll_reference_measurements();
        if let Some(result) = ui.channel_measurement(0, true) {
            return result;
        }
        ui.azr.ref_measure_worker.borrow_mut().as_mut().expect("measurement worker").wait_ready();
    }
}

#[test]
fn native_full_basic_values_are_inline_and_do_not_start_edge_analysis() {
    let mut ui = native(600_000);
    let before = ui.measurement_statistics_snapshot_for_test();
    ui.measure_last();
    for _ in 0..100 {
        assert_eq!(ui.meas_at(WaveId::Ch(0), Meas::Vpp), 0.5);
        assert!(ui.fact_meas(Meas::Vavg, WaveId::Ch(0)).abs() < 1e-15);
        assert_eq!(ui.meas_at(WaveId::Ch(0), Meas::Vrms), 0.25);
        assert!((ui.meas_at(WaveId::Ch(0), Meas::StdDev) - 0.25).abs() < 1e-15);
    }
    assert!(ui.azr.ref_measure_worker.borrow().is_none());
    assert_eq!(ui.measurement_statistics_snapshot_for_test(), before, "polling never counts an acquisition");
    assert!(ui.measured.ch[0].rises.is_empty());
    assert!(!ui.measurement_busy());
}

#[test]
fn native_full_edge_job_is_nonblocking_shared_and_reused_after_pan() {
    let mut ui = native(600_000);
    ui.m.meas.push((Meas::Freq, WaveId::Ch(0)));
    let (worker, release) = RefMeasureWorker::paused();
    *ui.azr.ref_measure_worker.borrow_mut() = Some(worker);
    ui.measure_last();
    assert!(ui.measurement_busy());
    assert!(ui.meas_at(WaveId::Ch(0), Meas::Freq).is_nan());
    let rows = ui.meas_rows();
    assert!(!rows[0].computing && rows[1].computing);
    assert_eq!(ui.azr.ref_measure_worker.borrow().as_ref().unwrap().submitted, 1);
    release.send(()).unwrap();
    let (analysis, t0) = wait(&mut ui);
    assert!((t0 - 0.01).abs() < 1e-12);
    assert!((ui.meas_at(WaveId::Ch(0), Meas::Freq) - 25e6).abs() < 1.0);
    for _ in 0..1_000 {
        assert!((ui.fact_meas(Meas::PWidth, WaveId::Ch(0)) - 20e-9).abs() < 1e-12);
        assert!((ui.meas_at(WaveId::Ch(0), Meas::PDuty) - 50.0).abs() < 1e-6);
    }
    ui.m.delay = 1.0;
    let (again, again_t0) = ui.channel_measurement(0, true).unwrap();
    assert!(Arc::ptr_eq(&analysis, &again));
    assert_eq!(again_t0, t0);
    assert_eq!(ui.azr.ref_measure_worker.borrow().as_ref().unwrap().submitted, 1);
    assert_eq!((ui.m.run, ui.counts.records), (RunState::Stop, 0));
}

#[test]
fn large_screen_pan_rejects_old_gate_and_preserves_native_timebase() {
    let mut ui = native(1_200_000);
    ui.m.meas_full_record = false;
    ui.m.meas = vec![(Meas::Freq, WaveId::Ch(0))];
    ui.m.tscale = tscales().iter().position(|&t| (t - 50e-6).abs() < 1e-10).unwrap();
    ui.m.delay = 0.0103;
    let first = ui.channel_measurement_key(0, false).unwrap().0;
    assert!(first.len > BACKGROUND_MEASUREMENT_POINTS);
    assert!(ui.channel_measurement(0, true).is_none());
    ui.m.delay = 0.0109;
    let second = ui.channel_measurement_key(0, false).unwrap().0;
    assert!(first != second);
    assert!(ui.channel_measurement(0, true).is_none());
    let (analysis, t0) = wait(&mut ui);
    assert_eq!(ui.azr.ch_measure[0].borrow().as_ref().unwrap().key, second);
    assert!(t0 > 0.0106 && t0 < 0.0107);
    assert!((analysis.get(Meas::Period) - 40e-9).abs() < 1e-12);
    assert_eq!(ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.dt, 1e-9);
    assert_eq!((ui.m.run, ui.counts.records), (RunState::Stop, 0));
}

#[test]
fn native_cache_rejects_conditioning_changes_and_new_acceptance_without_mutating_samples() {
    let mut ui = native(600_000);
    ui.m.meas = vec![(Meas::Freq, WaveId::Ch(0))];
    let frame = Arc::clone(&ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame);
    let original = frame.ch[0][0].to_bits();
    let first = ui.channel_measurement_key(0, false).unwrap().0;
    assert!(ui.channel_measurement(0, true).is_none());
    ui.m.ch[0].invert = true;
    ui.m.ch[0].coupling = Coupling::Ac;
    ui.m.ch[0].bw = BW_20M;
    let changed = ui.channel_measurement_key(0, false).unwrap().0;
    assert!(first != changed);
    let _ = wait(&mut ui);
    assert_eq!(ui.azr.ch_measure[0].borrow().as_ref().unwrap().key, changed);
    assert_eq!(frame.ch[0][0].to_bits(), original, "settings invalidate results, not immutable captures");
    // Replay can keep seq=1 and an allocator may repeat addresses. The accepted
    // acquisition counter must still invalidate that otherwise identical key.
    ui.counts.wfm_total += 1;
    let accepted = ui.channel_measurement_key(0, false).unwrap().0;
    assert!(accepted != changed);
    assert!(ui.channel_measurement(0, true).is_none());
    let _ = wait(&mut ui);
    assert_eq!(ui.azr.ch_measure[0].borrow().as_ref().unwrap().key, accepted);
    assert_eq!(frame.ch[0][0].to_bits(), original);
    assert_eq!((ui.m.run, ui.counts.records), (RunState::Stop, 0));
}

#[test]
fn a_row_writes_ratios_and_counts_without_a_prefix() {
    // breaks when a row formats a value without an SI unit with SI prefixes again: "498 m", "1.00", "1.50 krpm" (#198)
    let row = |v: f64, unit: &'static str| {
        let row = tools::MeasRow { name: String::new(), src: WaveId::Ch(0), v, unit, computing: false };
        (row.fmt(v), row.fmt4(v))
    };
    assert_eq!(row(0.498, ""), ("0.498".into(), "0.4980".into()));
    assert_eq!(row(1.0, ""), ("1".into(), "1".into()));
    assert_eq!(row(1500.0, "rpm"), ("1500 rpm".into(), "1500 rpm".into()));
    assert_eq!(row(0.002, "V"), ("2.00 mV".into(), "2.000 mV".into()));
}

#[test]
fn measurement_values_without_an_si_unit_take_no_prefix() {
    // breaks when a ratio gets an SI prefix again ("498 m", #198)
    assert_eq!(tools::meas_digits(0.498, "", 3), "0.498");
    assert_eq!(tools::meas_digits(-0.0123, "", 3), "-0.0123");
    assert_eq!(tools::meas_digits(12.345, "", 3), "12.3");
    assert_eq!(tools::meas_digits(9.996, "", 3), "10.0");
    assert_eq!(tools::meas_digits(0.4981, "", 4), "0.4981");
    // breaks when a count is written with decimals again ("1.00")
    assert_eq!(tools::meas_digits(1.0, "", 3), "1");
    assert_eq!(tools::meas_digits(0.0, "", 3), "0");
    assert_eq!(tools::meas_digits(123456.0, "", 3), "123456");
    // a large count and a tiny ratio go to exponent form
    assert_eq!(tools::meas_digits(2.5e7, "", 3), "2.50e7");
    assert_eq!(tools::meas_digits(1.5e-5, "", 3), "1.50e-5");
    // breaks when the units that are not SI get a prefix again ("1.50 krpm", "12.0 nppm")
    assert_eq!(tools::meas_digits(1500.0, "rpm", 3), "1500 rpm");
    assert_eq!(tools::meas_digits(-250.0, "rpm/s", 3), "-250 rpm/s");
    assert_eq!(tools::meas_digits(12.0, "ppm", 3), "12.0 ppm");
    assert_eq!(tools::meas_digits(0.012, "ppm", 3), "0.0120 ppm");
    assert_eq!(tools::meas_digits(f64::NAN, "ppm", 3), "---- ppm");
    // the SI units keep their prefix
    assert_eq!(tools::meas_digits(0.498, "V", 3), si_digits(0.498, "V", 3));
    assert_eq!(tools::meas_digits(1.0, "A", 4), "1.000 A");
}

// A record that is replaced before the worker has measured it (seen on a unit 2026-11-20: a 40 MHz square in 1 Mpts at
// 20 us/div).

/// The next record of a running acquisition: the same signal, a new frame, its samples `shift` earlier (the trigger
/// falls at another sample).
fn next_record(u: &mut Ui, shift: usize) {
    let mut last = u.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.as_ref().clone();
    last.ch[0].rotate_left(shift);
    let frame = Arc::new(crate::board::Frame { seq: last.seq + 1, ..last });
    let count = frame.ch[0].len() as f64;
    u.last[0] = Some(crate::wave::to_record(&frame, &u.m, 3600, count * 1e-9, -count * 0.5e-9));
    u.counts.wfm_total += 1;
    u.measure_last();
}

/// Polls until the worker's answer is taken and the next record is given to it.
fn answer(u: &mut Ui) {
    let jobs = |u: &Ui| u.azr.ref_measure_worker.borrow().as_ref().map_or(0, |w| w.submitted);
    let before = jobs(u);
    let start = Instant::now();
    while jobs(u) == before {
        assert!(start.elapsed() < HANG, "measurement completion never scheduled the next job");
        u.azr.ref_measure_worker.borrow_mut().as_mut().expect("measurement worker").wait_ready();
        u.poll_reference_measurements();
    }
}

#[test]
fn a_running_record_larger_than_the_worker_is_fast_shows_the_value_of_the_record_before() {
    let mut u = native(600_000);
    u.m.meas = vec![(Meas::Freq, WaveId::Ch(0)), (Meas::Rise, WaveId::Ch(0))];
    u.m.meas2.clear();
    u.m.run = RunState::Run;
    let freq = |u: &Ui| u.meas_at(WaveId::Ch(0), Meas::Freq);
    next_record(&mut u, 0);
    assert!(freq(&u).is_nan() && u.meas_rows()[0].computing, "nothing is measured yet");
    // every answer comes after the next record is there
    for round in 0..4 {
        next_record(&mut u, 0);
        answer(&mut u);
        assert!((freq(&u) - 25e6).abs() < 1e3, "round {round}: {}", freq(&u));
        assert!(u.meas_rows().iter().all(|r| !r.computing), "round {round}: a row says Computing");
    }
    // other settings: the value of the old ones does not stand in
    u.m.meas_hpct = 80.0;
    next_record(&mut u, 0);
    answer(&mut u);
    assert!(freq(&u).is_nan() && u.meas_rows()[0].computing, "an answer for other levels is not shown");
    next_record(&mut u, 0);
    answer(&mut u);
    assert!((freq(&u) - 25e6).abs() < 1e3, "{}", freq(&u));
    // stopped, the record stays and its own answer comes
    u.m.run = RunState::Stop;
    next_record(&mut u, 0);
    assert!(freq(&u).is_nan(), "a stopped record is not given the value of another");
}

/// A setting change moves the stamp while the record of the settings before is still shown: measured under the new
/// settings, that capture's value does not stand in for the first capture of the new ones (`RefMeasureKey::stamp`).
#[test]
fn a_running_capture_of_settings_left_does_not_stand_in_for_the_new_ones() {
    let mut u = native(600_000);
    u.m.meas = vec![(Meas::Freq, WaveId::Ch(0))];
    u.m.meas2.clear();
    u.m.run = RunState::Run;
    let freq = |u: &Ui| u.meas_at(WaveId::Ch(0), Meas::Freq);
    next_record(&mut u, 0);
    next_record(&mut u, 0);
    answer(&mut u);
    assert!((freq(&u) - 25e6).abs() < 1e3, "{}", freq(&u));
    // the change: the stamp moves, the old capture is measured again under it
    u.m.hw_stamp += 1;
    next_record(&mut u, 0);
    answer(&mut u);
    // the first capture of the new settings
    let mut frame = u.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.as_ref().clone();
    frame.stamp = u.m.hw_stamp;
    u.last[0] = Some(crate::wave::to_record(&Arc::new(frame), &u.m, 3600, 600e-6, -300e-6));
    next_record(&mut u, 0);
    // the answer for the capture before the change comes now, a record late
    answer(&mut u);
    assert!(freq(&u).is_nan() && u.meas_rows()[0].computing, "a value of the capture before the change stands in");
    next_record(&mut u, 0);
    answer(&mut u);
    assert!((freq(&u) - 25e6).abs() < 1e3, "a capture of the new settings stands in: {}", freq(&u));
}

/// A SINGLE pressed again: until the step arms it, the record shown is the capture of the SINGLE before, under the
/// same settings stamp; a remote query does not take it for the capture the new SINGLE brings (ADR 0109).
#[test]
fn a_single_pressed_again_is_not_measured_on_the_capture_before() {
    let mut u = Ui::new(Source::Hw { shared: Default::default(), seen: 0 });
    u.m.run = RunState::Run;
    u.m.trig_mode = TrigMode::Single;
    u.m.meas.clear();
    u.m.meas2.clear();
    u.meas_publish_request();
    u.meas_load_capture(2000, 0.25, u.m.hw_stamp);
    u.single_armed = false;
    assert!(!u.measured_capture_current(), "the capture of the SINGLE before stands in");
    u.single_armed = true;
    assert!(u.measured_capture_current());
}

/// The trigger of a running acquisition falls at another sample from record to record, so each record starts at
/// another time: still the same settings, the value of the record before stands in. A 250 kHz square, slow enough for
/// the trigger to find its edge (a faster one is smoothed away and the hardware point stands).
#[test]
fn a_running_record_whose_trigger_moves_shows_the_value_of_the_record_before() {
    let mut u = native(600_000);
    u.m.meas = vec![(Meas::Freq, WaveId::Ch(0))];
    u.m.meas2.clear();
    u.m.run = RunState::Run;
    u.m.trig_level = 0.0;
    let values: Vec<f32> = (0..600_000).map(|k| if k % 4000 < 2000 { -1.0 } else { 1.0 }).collect();
    let basic = crate::board::BasicStats::of(&values);
    let frame = crate::board::Frame {
        seq: 1,
        dt: 1e-9,
        pre: 300_000,
        ch: [values, Vec::new(), Vec::new(), Vec::new()],
        basic: [basic, Default::default(), Default::default(), Default::default()],
        ..Default::default()
    };
    u.last[0] = Some(crate::wave::to_record(&Arc::new(frame), &u.m, 3600, 600e-6, -300e-6));
    let freq = |u: &Ui| u.meas_at(WaveId::Ch(0), Meas::Freq);
    let start = |u: &Ui| u.channel_measurement_key(0, false).map(|k| k.1);
    next_record(&mut u, 0);
    let first = start(&u);
    for round in 0..4 {
        next_record(&mut u, 3);
        assert_ne!(start(&u), first, "round {round}: the record starts at another time");
        answer(&mut u);
        assert!((freq(&u) - 250e3).abs() < 10.0, "round {round}: {}", freq(&u));
        assert!(u.meas_rows().iter().all(|r| !r.computing), "round {round}: a row says Computing");
    }
    // another coupling of the channel: the value of the old one does not stand in
    u.m.ch[0].invert = true;
    next_record(&mut u, 3);
    assert!(freq(&u).is_nan() && u.meas_rows()[0].computing, "a value of the channel before inverting is not shown");
}

/// In roll and scan the last finished value can be from before a change of the signal: it does not stand in.
#[test]
fn a_running_roll_or_scan_record_does_not_show_the_value_of_the_record_before() {
    for (roll, scan) in [(true, false), (false, true)] {
        let mut u = native(600_000);
        u.m.meas = vec![(Meas::Freq, WaveId::Ch(0))];
        u.m.meas2.clear();
        u.m.run = RunState::Run;
        let mut frame = u.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.as_ref().clone();
        (frame.roll, frame.scan) = (roll, scan);
        u.last[0] = Some(crate::wave::to_record(&Arc::new(frame), &u.m, 3600, 600e-6, -300e-6));
        next_record(&mut u, 0);
        for round in 0..3 {
            next_record(&mut u, 0);
            answer(&mut u);
            let f = u.meas_at(WaveId::Ch(0), Meas::Freq);
            assert!(f.is_nan(), "roll {roll} scan {scan} round {round}: the value of the record before shows ({f})");
        }
    }
}

/// Two large records measured in full (a phase row between them) while new records come faster than the worker
/// answers: each channel is given its turn, the second one is not starved by the first (#672: CH2 stayed 9.9E37 in
/// RUN while CH1 had values).
#[test]
fn running_large_records_of_two_channels_are_measured_in_turn() {
    let count = 1_200_000;
    let mut u = native(count);
    u.m.ch.iter_mut().enumerate().for_each(|(c, ch)| ch.on = c < 2);
    u.m.meas = vec![(Meas::Vpp, WaveId::Ch(1)), (Meas::Freq, WaveId::Ch(0))];
    u.m.meas2 = vec![(4, WaveId::Ch(0), WaveId::Ch(1))];
    // the screen is a part of the record: its values do not come from the frame's statistics
    u.m.meas_full_record = false;
    u.m.tscale = tscales().iter().position(|&t| (t - 50e-6).abs() < 1e-10).unwrap();
    u.m.run = RunState::Run;
    let values: Vec<f32> = (0..count).map(|k| if k % 40 < 20 { -0.25 } else { 0.25 }).collect();
    let mut seq = 1;
    let mut next = |u: &mut Ui| {
        seq += 1;
        let ch = [values.clone(), values.clone(), Vec::new(), Vec::new()];
        let basic = std::array::from_fn(|c| crate::board::BasicStats::of(&ch[c]));
        let frame = Arc::new(crate::board::Frame { seq, dt: 1e-9, pre: count / 2, ch, basic, ..Default::default() });
        u.last[0] = Some(crate::wave::to_record(&frame, &u.m, 3600, count as f64 * 1e-9, -(count as f64) * 0.5e-9));
        u.counts.wfm_total += 1;
        u.measure_last();
    };
    next(&mut u);
    let gate = u.channel_measurement_key(1, true).unwrap().0.len;
    assert!(gate > BACKGROUND_MEASUREMENT_POINTS && gate < count, "the gate is a large part of the record: {gate}");
    for _ in 0..6 {
        next(&mut u);
        answer(&mut u);
    }
    let vpp = u.meas_at(WaveId::Ch(1), Meas::Vpp);
    assert!((vpp - 0.5).abs() < 1e-6, "CH2 Vpp in RUN: {vpp}");
    assert!((u.meas_at(WaveId::Ch(0), Meas::Freq) - 25e6).abs() < 1e3, "CH1 is measured too");
}

/// A record that reached the end of its range (`Frame::range`) leaves out what the clipping spoils, as the stock does
/// (`oos_dsp::measure::Clip::spoils`); one that stays inside, or has no range (demo), keeps every value.
#[test]
fn a_clipped_record_leaves_out_what_the_clipping_spoils() {
    let count = 4000;
    let frame = |values: Vec<f32>, range: Option<(f32, f32)>| {
        let basic = crate::board::BasicStats::of(&values);
        Arc::new(crate::board::Frame {
            seq: 1,
            dt: 1e-9,
            pre: count / 2,
            ch: [values, Vec::new(), Vec::new(), Vec::new()],
            basic: [basic, Default::default(), Default::default(), Default::default()],
            range: [range, None, None, None],
            ..Default::default()
        })
    };
    let sine = |lo: f32, hi: f32| -> Vec<f32> {
        (0..count).map(|k| (0.5 * (k as f32 * std::f32::consts::TAU / 400.0).sin()).clamp(lo, hi)).collect()
    };
    let cases = [
        ("fits", sine(-1.0, 1.0), Some((-1.0, 1.0)), [false; 4]),
        ("top", sine(-1.0, 0.3), Some((-1.0, 0.3)), [true, true, false, false]),
        ("both", sine(-0.3, 0.3), Some((-0.3, 0.3)), [true; 4]),
        ("no range", sine(-0.3, 0.3), None, [false; 4]),
    ];
    for (name, values, range, want) in cases {
        let mut ui = native(count);
        let f = frame(values, range);
        ui.last[0] = Some(crate::wave::to_record(&f, &ui.m, 3600, count as f64 * 1e-9, -(count as f64) * 0.5e-9));
        ui.measure_last();
        let got = [Meas::Vpp, Meas::Vmax, Meas::Vavg, Meas::Vmin].map(|k| ui.meas_at(WaveId::Ch(0), k).is_nan());
        assert_eq!(got, want, "{name}: Vpp, Vmax, Vavg, Vmin left out");
        // a row with its own reference levels is left out like the shared one (both levels: as Pk-pk)
        ui.meas_own.rows.insert(
            (Meas::Rise, WaveId::Ch(0)),
            reflook::MeasOwn { refs_set: true, low: 0.2, high: 0.8, ..reflook::MeasOwn::shared(&ui.m) },
        );
        assert_eq!(ui.meas_number(WaveId::Ch(0), Meas::Rise).is_nan(), want[0], "{name}: Rise with its own levels");
    }
}

/// A channel whose record reached an end of its range is clipping (`channel_clipping`): the plot names it and
/// `:CHANnel<n>:CLIPping?` answers 1; a record inside its range, one with no range (demo) or a channel that is off is not.
#[test]
fn a_clipped_record_is_named_and_answered() {
    let count = 4000;
    let sine = |lo: f32, hi: f32| -> Vec<f32> {
        (0..count).map(|k| (0.5 * (k as f32 * std::f32::consts::TAU / 400.0).sin()).clamp(lo, hi)).collect()
    };
    // the red note sits at the start of the status line, at the top left of the plot
    let red_in_note = |ui: &mut Ui| {
        let mut cv = Canvas::new(1024, 600);
        ui.render(&mut cv);
        let g = ui.plot.grid;
        let band = (g.y..g.y + 24).flat_map(|y| (g.x..g.x + g.w / 2).map(move |x| (x, y)));
        band.filter(|&(x, y)| cv.px[(y * cv.w + x) as usize] & 0xff_ffff == RED).count()
    };
    let cases = [
        ("fits", sine(-1.0, 1.0), Some((-1.0, 1.0)), true, false),
        ("top", sine(-1.0, 0.3), Some((-1.0, 0.3)), true, true),
        ("bottom", sine(-0.3, 1.0), Some((-0.3, 1.0)), true, true),
        ("no range", sine(-0.3, 0.3), None, true, false),
        ("off", sine(-0.3, 0.3), Some((-0.3, 0.3)), false, false),
    ];
    let mut scpi = crate::scpi::Scpi::open(0);
    for (name, values, range, on, want) in cases {
        let mut ui = native(count);
        let basic = crate::board::BasicStats::of(&values);
        let f = Arc::new(crate::board::Frame {
            seq: 1,
            dt: 1e-9,
            pre: count / 2,
            ch: [values, Vec::new(), Vec::new(), Vec::new()],
            basic: [basic, Default::default(), Default::default(), Default::default()],
            range: [range, None, None, None],
            ..Default::default()
        });
        ui.last[0] = Some(crate::wave::to_record(&f, &ui.m, 3600, count as f64 * 1e-9, -(count as f64) * 0.5e-9));
        ui.measure_last();
        ui.m.ch[0].on = on;
        assert_eq!(ui.channel_clipping(0), want, "{name}");
        assert!(!ui.channel_clipping(1), "{name}: CH2 has no range");
        let note = want.then(|| "Clipping: CH1 \u{b7} raise V/div or move the trace".to_string());
        assert_eq!(ui.clipping_note(), note, "{name}: the note names the clipping channels");
        let red = red_in_note(&mut ui);
        assert_eq!(red > 0, want, "{name}: red pixels of the note at the top of the plot: {red}");
        let cv = Canvas::new(1024, 600);
        let answer = scpi.exec_line(&mut ui, &cv, ":CHANnel1:CLIPping?");
        assert_eq!(String::from_utf8_lossy(&answer).trim(), if want { "1" } else { "0" }, "{name}");
    }
    let mut ui = native(count);
    let cv = Canvas::new(1024, 600);
    scpi.exec_line(&mut ui, &cv, ":CHANnel1:CLIPping 1");
    assert!(String::from_utf8_lossy(&scpi.exec_line(&mut ui, &cv, ":SYST:ERR?")).starts_with("-113,"), "a query only");
}

#[test]
fn full_record_background_job_uses_the_retained_capture_after_a_far_view() {
    let mut ui = native(600_000);
    ui.stop.raw = ui.last[0].clone();
    ui.last[0] = native(600_000).last[0].take();
    ui.m.meas.push((Meas::Freq, WaveId::Ch(0)));
    assert!(ui.channel_measurement(0, true).is_none());
    let (analysis, t0) = wait(&mut ui);
    assert!((analysis.get(Meas::Freq) - 25e6).abs() < 1.0);
    assert!((t0 - 0.01).abs() < 1e-12);
    assert_eq!(ui.channel_basic_reading(0, Meas::Vpp), Some(0.5));
}

/// Break it catches (review of #1037): a value of a capture before a setting change, kept while the record of the
/// new settings is computing (`measure_channel_sources`), written down under the new stamp. A held pair record then
/// released `:MEASure:ITEM?` with that value (`measured_capture_current`).
#[test]
fn a_value_kept_while_computing_keeps_the_stamp_of_its_capture() {
    let mut u = native(600_000);
    u.m.meas = vec![(Meas::Freq, WaveId::Ch(0))];
    u.m.meas2.clear();
    u.m.run = RunState::Run;
    next_record(&mut u, 0);
    next_record(&mut u, 0);
    answer(&mut u);
    let before = u.last[0].clone().unwrap();
    // the change: captures of the new settings that hold no samples to analyse (the worker's analysis is no valid one)
    u.m.hw_stamp += 1;
    let mut frame = before.raw.as_ref().unwrap().frame.as_ref().clone();
    frame.stamp = u.m.hw_stamp;
    frame.ch[0].fill(f32::NAN);
    u.last[0] = Some(crate::wave::to_record(&Arc::new(frame), &u.m, 3600, 600e-6, -300e-6));
    u.measure_last();
    let start = Instant::now();
    while u.azr.ch_measure_pending[0].get().is_some() {
        assert!(start.elapsed() < HANG, "the record of the new settings is never measured");
        u.azr.ref_measure_worker.borrow_mut().as_mut().expect("measurement worker").wait_ready();
        u.poll_reference_measurements();
    }
    // a measurement of the capture before comes in late (`measure_rec`: a raw record waiting for the worker)
    u.measure_rec(&before);
    let old = u.meas_bg.stamp;
    assert!(u.measured.ch[0].valid && old != Some(u.m.hw_stamp), "the capture before is measured");
    // the next record of the new settings is computing: the value before is kept, and so is its stamp
    next_record(&mut u, 0);
    assert!(u.measured.ch[0].valid, "the value before is kept while the new record is computing");
    assert_eq!(u.meas_bg.stamp, old, "the value kept is recorded under the stamp of the new settings");
}

/// A running hardware session, CH1 alone at 10 us/div with `meas` shown and the background measurement worker on,
/// and a frame of CH1 for it: raw (a square of 40 samples a period) or the min/max pairs of the live compression (a
/// square of 400 points a period, a frequency the signal does not have), `acq` points deep.
fn compressed_session(
    meas: Vec<(Meas, WaveId)>,
) -> (Ui, crate::board::HwShared, impl Fn(u64, bool, usize) -> crate::board::Frame) {
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.run = RunState::Run;
    ui.m.ch.iter_mut().enumerate().for_each(|(c, ch)| ch.on = c == 0);
    (ui.m.meas, ui.m.meas2) = (meas, Vec::new());
    ui.m.tscale = tscales().iter().position(|&t| (t as f64 - 10e-6).abs() < 1e-11).unwrap();
    ui.measure_in_background();
    let n = 40_000usize;
    let dt = ui.m.time_per_div() as f64 * HDIV as f64 * 1.2 / n as f64;
    let frame = move |seq: u64, envelope: bool, acq: usize| {
        let period = if envelope { 400 } else { 40 };
        let v: Vec<f32> = (0..n).map(|i| if i % period < period / 2 { -0.5 } else { 0.5 }).collect();
        let basic = crate::board::BasicStats::of(&v);
        crate::board::Frame {
            seq,
            dt,
            pre: n / 2,
            ch: [v, Vec::new(), Vec::new(), Vec::new()],
            basic: [basic, Default::default(), Default::default(), Default::default()],
            envelope,
            acq: (1.0 / dt, acq),
            ..Default::default()
        }
    };
    (ui, shared, frame)
}

/// Break it catches (unit 2026-12-09, a 1 MHz square at 1 Mpts and 1 ms/div): the background worker took the record
/// shown when it was free, and while a raw record's request was still open that was a held pair record of the live
/// compression (`meas_poll` checked `deepmeas::hold` only). Its pairs' frequency replaced the raw record's:
/// `:MEASure:ITEM? FREQ` answered 1.02 to 1.07 MHz, or 9.9E37, two queries in three.
#[test]
fn the_background_worker_never_measures_a_held_compressed_pair_record() {
    let (mut ui, shared, frame) = compressed_session(vec![(Meas::Freq, WaveId::Ch(0))]);
    let settle = |ui: &mut Ui| {
        for _ in 0..3 {
            ui.step(0.02);
            ui.meas_settle_background();
        }
    };
    shared.lock().unwrap().queue.push_back(frame(1, false, 100_000));
    settle(&mut ui);
    let raw = ui.meas(0, Meas::Freq);
    let dt = ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.dt;
    assert!((raw * 40.0 * dt - 1.0).abs() < 1e-3, "the raw record's frequency: {raw}");
    for seq in 2..5 {
        shared.lock().unwrap().queue.push_back(frame(seq, true, 100_000));
        ui.step(0.02);
        assert!(crate::compress::hold(&ui.m, ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| &*r.frame)));
        // a raw record's request still open when the worker comes free (it was busy when that record came)
        ui.meas_bg.want = true;
        settle(&mut ui);
        let held = ui.meas(0, Meas::Freq);
        assert!((held / raw - 1.0).abs() < 1e-9, "pair record {seq} measured in place of the raw one: {held}");
    }
}

/// Break it catches (unit 2026-12-09, a 1 MHz square at 10 Mpts and 1 ms/div, a Frequency row alone): no raw deep
/// reads were asked for (`deepmeas::want` looked for a mean-type row only), the frequency was measured on the record's
/// min/max pairs, and it had no value on the screen either. A Frequency row now asks for the raw window; without one
/// the pairs answer only what they keep (`framestats::pairs_keep`): no frequency rather than a wrong one.
#[test]
fn a_frequency_row_asks_for_raw_deep_reads_and_deep_pairs_give_no_frequency() {
    crate::deepmeas::force(Some(true));
    let (mut ui, _shared, frame) = compressed_session(vec![(Meas::Freq, WaveId::Ch(0))]);
    assert!(crate::deepmeas::want(&ui.m).is_some(), "a Frequency row needs samples");
    ui.m.meas = vec![(Meas::Vpp, WaveId::Ch(0)), (Meas::Vmax, WaveId::Ch(0))];
    assert!(crate::deepmeas::want(&ui.m).is_none(), "Pk-pk and Max come from the pairs");
    // a 10 M record's pairs shown, no raw window asked for
    let f = Arc::new(frame(1, true, 10_000_000));
    let span = f.ch[0].len() as f64 * f.dt;
    ui.last[0] = Some(crate::wave::to_record(&f, &ui.m, 3600, span, -span / 2.0));
    ui.measure_last();
    ui.meas_settle_background();
    assert!(ui.meas(0, Meas::Freq).is_nan(), "a frequency of the pairs: {}", ui.meas(0, Meas::Freq));
    assert!(ui.meas(0, Meas::Period).is_nan() && ui.meas(0, Meas::PDuty).is_nan());
    assert!((ui.meas(0, Meas::Vpp) - 1.0).abs() < 1e-3, "Pk-pk of the pairs: {}", ui.meas(0, Meas::Vpp));
    crate::deepmeas::force(None);
}

/// Break it catches (review of #1089): a deep record measured on its pairs (a Pk-pk row alone asks for no raw window),
/// then a Frequency row added: the raw reads start and the pair record is held, and the frequency the pairs gave
/// (`meas_bg.env`) was shown as the held value until the first raw window. What the pairs do not keep is no value until
/// a raw record is measured.
#[test]
fn a_held_value_the_pairs_gave_is_no_value_for_what_pairs_do_not_keep() {
    crate::deepmeas::force(Some(true));
    let (mut ui, _shared, frame) = compressed_session(vec![(Meas::Vpp, WaveId::Ch(0))]);
    ui.meas_bg.worker = None;
    let f = Arc::new(frame(1, true, 10_000_000));
    let span = f.ch[0].len() as f64 * f.dt;
    ui.last[0] = Some(crate::wave::to_record(&f, &ui.m, 3600, span, -span / 2.0));
    let rec = ui.last[0].clone().unwrap();
    ui.measure_rec(&rec);
    assert!(ui.meas_bg.env[0], "measured on the pairs");
    assert!(ui.measured.ch[0].get(Meas::Freq).is_finite(), "the pairs gave a frequency");
    // a Frequency row: raw reads are asked for, the pair record is held
    ui.m.meas.push((Meas::Freq, WaveId::Ch(0)));
    assert!(crate::deepmeas::hold(&ui.m, ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| &*r.frame)));
    assert!(ui.meas(0, Meas::Freq).is_nan(), "the pairs' frequency shown: {}", ui.meas(0, Meas::Freq));
    assert!((ui.meas(0, Meas::Vpp) - 1.0).abs() < 1e-3, "Pk-pk of the pairs stays: {}", ui.meas(0, Meas::Vpp));
    crate::deepmeas::force(None);
}
