// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The live analysis thread driven by the test (`Worker::manual`): the test takes each job, runs it with `run` and
//! hands the result back with the cost it chooses. No sleeps, no clock but `Ui::now`.

use super::*;
use std::sync::mpsc::{Receiver, SyncSender};

/// The demo screen on the spectrum view with a 1 kHz sine on CH1, and a thread the test drives.
fn live() -> (Ui, Receiver<Job>, SyncSender<Done>) {
    let mut ui = crate::ui::testkit::demo_ui();
    ui.m.view = AView::Spectrum;
    ui.m.spec_src = WaveId::Ch(0);
    ui.m.spec_trace = 1; // Average
    let mut rec = Ui::blank_record();
    rec.dt = 1e-5;
    rec.ch[0] = (0..4096).map(|i| (std::f64::consts::TAU * 1e3 * i as f64 * 1e-5).sin() as f32).collect();
    ui.last[0] = Some(rec);
    let (worker, jobs, results) = Worker::manual();
    ui.azr.bg.worker = Some(worker);
    (ui, jobs, results)
}

/// The thread's work on the job out, taking `cost` seconds.
fn finish(jobs: &Receiver<Job>, results: &SyncSender<Done>, plan: &mut spectrum::Plan, cost: f64) {
    let done = run(plan, jobs.try_recv().expect("a job is out"));
    results.send(Done { cost, ..done }).unwrap();
}

fn count(ui: &Ui) -> u32 {
    ui.azr.spec_avg.as_ref().map_or(0, spectrum::Avg::count)
}

// Trigger jitter can move the raw window's end by one sample without changing the DSP's rounded window.
#[test]
fn auto_rbw_keeps_averaging_when_the_record_varies_by_one_sample() {
    for background in [false, true] {
        let (mut ui, jobs, results) = live();
        if !background {
            ui.azr.bg.worker = None;
        }
        ui.m.spec_rbw = 0.0;
        let mut plan = spectrum::Plan::default();
        for n in 1..=6 {
            ui.last[0].as_mut().unwrap().ch[0].resize(4096 + (n as usize + 1) % 2, 0.0);
            ui.now += 1.0;
            ui.analyzer_update_live();
            if background {
                finish(&jobs, &results, &mut plan, 0.0);
                ui.analysis_poll();
            }
            assert_eq!(count(&ui), n, "background {background}: every live record contributes");
        }
    }
}

// A dead thread must release its busy state and its waiting record so live updates can compute at once again.
#[test]
fn a_disconnected_thread_falls_back_to_the_frame_loop() {
    for pending in [false, true] {
        let (mut ui, jobs, results) = live();
        ui.analyzer_update_live();
        if pending {
            ui.analyzer_update_live();
        }
        assert!(ui.azr.bg.worker.as_ref().unwrap().busy());
        drop(jobs);
        drop(results);
        ui.analysis_poll();
        assert!(ui.azr.bg.worker.is_none(), "the dead worker is removed even while busy");
        assert!(ui.azr.bg.pending.is_none(), "no record waits for the dead thread");
        ui.analyzer_update_live();
        assert_eq!(count(&ui), 1, "the next live update computes in the frame loop");
        assert!(ui.azr.spec.as_ref().is_some_and(|s| !s.dbv.is_empty()));
    }
}

// Break it catches: a second job handed over while one is out, more than one record kept waiting, the newest one
// dropped instead of kept, or a live update that still computes in the frame loop when the thread is there.
#[test]
fn one_job_is_out_and_the_newest_record_waits_in_one_slot() {
    let (mut ui, jobs, results) = live();
    let mut plan = spectrum::Plan::default();
    ui.analyzer_update_live();
    assert!(ui.azr.spec.is_none(), "the live spectrum is the thread's");
    for amplitude in [2.0, 3.0, 4.0] {
        ui.now += 1.0;
        ui.last[0].as_mut().unwrap().ch[0].iter_mut().for_each(|x| *x = *x / x.abs().max(1e-9) * amplitude);
        ui.analyzer_update_live();
    }
    finish(&jobs, &results, &mut plan, 0.0);
    assert!(jobs.try_recv().is_err(), "one job out, the others wait");
    ui.analysis_poll();
    assert_eq!(count(&ui), 1);
    // the record that waited is the newest of the three, handed over as the first job came back
    let Job::Spectrum(waited) = jobs.try_recv().expect("the newest record goes next") else { panic!("spectrum") };
    assert_eq!(waited.v.iter().fold(0.0f32, |a, x| a.max(x.abs())), 4.0);
    assert!(jobs.try_recv().is_err());
}

// Break it catches: the last record before a Stop left without a spectrum when it came while a job was out (the
// stopped screen then shows the waveform of the last record and the spectrum of an older one, for good).
#[test]
fn the_last_record_before_a_stop_gets_its_spectrum() {
    let (mut ui, jobs, results) = live();
    let mut plan = spectrum::Plan::default();
    ui.analyzer_update_live();
    ui.now += 1.0;
    ui.last[0].as_mut().unwrap().ch[0].iter_mut().for_each(|x| *x *= 0.5);
    ui.analyzer_update_live();
    ui.m.run = RunState::Stop;
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert_eq!(count(&ui), 2, "the last record's spectrum came after the stop");
    assert!(jobs.try_recv().is_err());
}

// Break it catches: a result shown after the settings or the source changed while it was out, or after the averaging
// was restarted.
#[test]
fn a_result_of_an_older_key_is_dropped() {
    let mut plan = spectrum::Plan::default();
    for change in 0..3 {
        let (mut ui, jobs, results) = live();
        ui.analyzer_update_live();
        match change {
            0 => ui.m.spec_win = oos_dsp::math::Window::Flattop,
            1 => ui.m.spec_src = WaveId::Ch(1),
            _ => ui.spec_restart(),
        }
        if change < 2 {
            // the frame loop meets the new key (here a computation made at once, as a menu or SCPI makes it)
            ui.analyzer_update();
        }
        let shown = ui.azr.spec.clone();
        finish(&jobs, &results, &mut plan, 0.0);
        ui.analysis_poll();
        assert_eq!(ui.azr.spec, shown, "change {change}: the stale result is not shown");
    }
}

// Break it catches: the distortion of the spectrum before a restart or a key change still shown while the new one is
// out, so the list shows old f1, THD and SNR values instead of dashes.
#[test]
fn the_distortion_of_an_older_key_is_not_shown() {
    let mut plan = spectrum::Plan::default();
    for change in 0..2 {
        let (mut ui, jobs, results) = live();
        ui.m.spec_dist = true;
        ui.analyzer_update_live();
        finish(&jobs, &results, &mut plan, 0.0);
        ui.analysis_poll();
        assert!(ui.azr.dist.is_some(), "change {change}: measured");
        ui.now += 1.0;
        match change {
            // the frame loop meets the new key
            0 => ui.m.spec_win = oos_dsp::math::Window::Flattop,
            _ => ui.spec_restart(),
        }
        ui.analyzer_update_live();
        assert!(ui.azr.dist.is_none(), "change {change}: the old distortion is gone while the new one is out");
        let sp = ui.azr.spec.clone().expect("the last spectrum stays on the screen");
        let facts = ui.spec_facts(&sp, false);
        assert!(facts.iter().any(|(l, v)| l == "THD" && v == "-"), "change {change}: {facts:?}");
        finish(&jobs, &results, &mut plan, 0.0);
        ui.analysis_poll();
        assert!(ui.azr.dist.is_some(), "change {change}: the new result brings its distortion");
    }
}

// Break it catches: a live cadence above one spectrum a frame, or a thread kept busier than half of a core.
#[test]
fn the_live_cadence_keeps_its_budget() {
    let (mut ui, jobs, results) = live();
    let mut plan = spectrum::Plan::default();
    ui.now = 10.0;
    ui.analyzer_update_live();
    // 100 ms of work: the next job not before 10.0 + 0.1 / 0.5
    finish(&jobs, &results, &mut plan, 0.1);
    ui.now = 10.15;
    ui.analysis_poll();
    ui.analyzer_update_live();
    assert!(jobs.try_recv().is_err(), "within the budget no job starts");
    ui.now = 10.2;
    ui.analyzer_update_live();
    // a short job: one frame of the screen at most
    finish(&jobs, &results, &mut plan, 1e-4);
    ui.analysis_poll();
    ui.now = 10.2 + MIN_INTERVAL_S / 2.0;
    ui.analyzer_update_live();
    assert!(jobs.try_recv().is_err());
    ui.now = 10.2 + MIN_INTERVAL_S;
    ui.analyzer_update_live();
    assert!(jobs.try_recv().is_ok());
}

// Break it catches: a computation made at once (a menu, SCPI) between live jobs that restarts the averaging, or a
// second trace state beside `azr.spec_avg`, so live averaging never builds up.
#[test]
fn a_computation_between_live_jobs_keeps_the_average_growing() {
    let (mut ui, jobs, results) = live();
    let mut plan = spectrum::Plan::default();
    ui.analyzer_update_live();
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert_eq!(count(&ui), 1);
    ui.analyzer_update();
    assert_eq!(count(&ui), 2);
    ui.now += 1.0;
    ui.analyzer_update_live();
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert_eq!(count(&ui), 3);
}

// Break it catches: the record waiting for the settings before such a change measured after it.
#[test]
fn a_waiting_record_of_an_older_key_is_not_submitted() {
    let (mut ui, jobs, results) = live();
    let mut plan = spectrum::Plan::default();
    ui.analyzer_update_live();
    ui.now += 1.0;
    ui.analyzer_update_live();
    ui.m.spec_rbw = 50.0;
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert!(jobs.try_recv().is_err());
}

// Break it catches: a result folded and shown for a frame after the settings changed from outside the frame loop
// (SCPI, a remote page), before the frame loop's next update meets the new key.
#[test]
fn a_result_after_a_change_from_outside_is_dropped() {
    let (mut ui, jobs, results) = live();
    let mut plan = spectrum::Plan::default();
    ui.analyzer_update_live();
    ui.m.spec_rbw = 50.0; // as `:SPECtrum:RBW` sets it, no menu restart
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert!(ui.azr.spec.is_none(), "the result of the old RBW is not shown");
}

// Break it catches: a record too short for a spectrum that leaves the last spectrum, its lines and the distortion on
// the screen in the background, where the frame loop shows it empty.
#[test]
fn a_record_without_a_spectrum_clears_the_one_shown() {
    let (mut ui, jobs, results) = live();
    let mut plan = spectrum::Plan::default();
    ui.analyzer_update_live();
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert!(ui.azr.spec.as_ref().is_some_and(|s| !s.dbv.is_empty()) && !ui.azr.peaks.is_empty());
    ui.last[0].as_mut().unwrap().ch[0].truncate(8);
    ui.now += 1.0;
    ui.analyzer_update_live();
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert!(ui.azr.spec.as_ref().is_some_and(|s| s.dbv.is_empty()) && ui.azr.peaks.is_empty());
}

// A source, provenance or trace-mode change must start fresh even with identical DSP grid settings.
#[test]
fn a_new_live_key_restarts_the_trace_state() {
    for change in 0..3 {
        let (mut ui, jobs, results) = live();
        ui.m.spec_harm = 0;
        let mut plan = spectrum::Plan::default();
        ui.analyzer_update_live();
        finish(&jobs, &results, &mut plan, 0.0);
        ui.analysis_poll();
        assert_eq!(count(&ui), 1);
        match change {
            0 => {
                ui.last[0].as_mut().unwrap().ch[1] = ui.last[0].as_ref().unwrap().ch[0].clone();
                ui.m.ch[0].on = false;
                ui.m.ch[1].on = true;
            }
            1 => ui.last[0].as_mut().unwrap().input = SampleKind::HiRes,
            _ => ui.m.spec_trace = 2,
        }
        ui.now += 1.0;
        ui.analyzer_update_live();
        assert!(ui.azr.spec_avg.is_none(), "change {change}: old trace is cleared before folding");
        finish(&jobs, &results, &mut plan, 0.0);
        ui.analysis_poll();
        assert_eq!(count(&ui), 1, "change {change}: only the new source contributes");
    }
}

const MODES: [PowerMode; 6] = [
    PowerMode::Quality,
    PowerMode::Harmonics,
    PowerMode::Switching,
    PowerMode::Ripple,
    PowerMode::Capacitance,
    PowerMode::Rail,
];

/// A record of `n` samples: a square voltage of `volts` on CH1, a shifted current on CH2.
fn power_record(n: usize, volts: f32) -> Record {
    let mut rec = Ui::blank_record();
    rec.dt = 1e-5;
    rec.ch[0] = (0..n).map(|k| if k % 200 < 100 { -volts } else { volts }).collect();
    rec.ch[1] = (0..n).map(|k| if (k + 30) % 200 < 100 { -0.5 } else { 1.0 }).collect();
    rec
}

/// The power view on CH1 and CH2 with a thread the test drives: a job stays out until the test finishes it.
fn power_live() -> (Ui, Receiver<Job>, SyncSender<Done>) {
    let (mut ui, jobs, results) = live();
    ui.m.view = AView::Power;
    ui.m.ch[0].on = true;
    ui.m.ch[1].on = true;
    (ui.m.pw_v, ui.m.pw_i) = (WaveId::Ch(0), WaveId::Ch(1));
    ui.last[0] = Some(power_record(4096, 2.0));
    (ui, jobs, results)
}

/// The rows the frame loop computes at once for what `ui` holds now.
fn inline_rows(ui: &mut Ui) -> Vec<String> {
    let worker = ui.azr.bg.worker.take();
    ui.analyzer_update();
    ui.azr.bg.worker = worker;
    ui.azr.power.clone()
}

fn next_record(ui: &mut Ui, volts: f32) {
    ui.now += 1.0;
    ui.last[0] = Some(power_record(4096, volts));
    ui.analyzer_update_live();
}

// Break it catches: a live power update computed in the frame loop, or a thread that measures less than the full record
// or something else than the frame loop does.
#[test]
fn the_thread_measures_the_power_rows_the_frame_loop_does() {
    for mode in MODES {
        let (mut ui, jobs, results) = power_live();
        let mut plan = spectrum::Plan::default();
        ui.m.pw_mode = mode;
        ui.last[0] = Some(power_record(200_000, 2.0));
        ui.analyzer_update_live();
        assert!(ui.azr.power.is_empty(), "{mode:?}: the live rows are the thread's");
        let Job::Power(job) = jobs.try_recv().expect("a job is out") else { panic!("power") };
        assert_eq!(job.input.taken.v[0], ui.last[0].as_ref().unwrap().ch[0], "{mode:?}: the whole record");
        results.send(run(&mut plan, Job::Power(job))).unwrap();
        ui.analysis_poll();
        let rows = ui.azr.power.clone();
        assert!(!rows.is_empty());
        assert_eq!(rows, inline_rows(&mut ui), "{mode:?}");
    }
}

// Break it catches: a second job out, a record other than the newest kept, or results dropped only because a newer
// record of the same capture came, so a running acquisition never shows rows.
#[test]
fn a_running_power_page_shows_each_result_and_keeps_the_newest_record() {
    let (mut ui, jobs, results) = power_live();
    let mut plan = spectrum::Plan::default();
    ui.analyzer_update_live();
    for volts in [3.0, 4.0, 5.0] {
        next_record(&mut ui, volts);
    }
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert!(ui.azr.power[0].starts_with("Vrms 2.00 V"), "{:?}", ui.azr.power);
    ui.m.run = RunState::Stop;
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert!(ui.azr.power[0].starts_with("Vrms 5.00 V"), "{:?}", ui.azr.power);
    assert!(jobs.try_recv().is_err());
}

/// A change after which the rows of a job made before it are not those of the page.
type Change = (&'static str, fn(&mut Ui));

const CHANGES: [Change; 10] = [
    ("mode", |ui| ui.m.pw_mode = PowerMode::Switching),
    ("voltage source", |ui| ui.m.pw_v = WaveId::Ch(1)),
    ("current source", |ui| ui.m.pw_i = WaveId::Ch(0)),
    ("input source", |ui| ui.m.pw_vin = Some(WaveId::Ch(1))),
    ("reference voltage", |ui| ui.m.pw_ref = Some(1.0)),
    ("line frequency", |ui| ui.m.pw_fline = 60.0),
    ("channel unit", |ui| ui.m.ch[1].unit = AmpUnit::A),
    ("deskew", |ui| ui.m.deskew_ch[0] = 1e-6),
    ("capture", |ui| ui.m.hw_stamp += 1),
    ("cleared", |ui| ui.last[0] = None),
];

// Break it catches: rows of another mode, source, setting or capture shown, whether the frame loop met the change in a
// live update or it came from outside with the scope stopped.
#[test]
fn power_rows_of_another_key_are_dropped() {
    let mut plan = spectrum::Plan::default();
    for (name, change) in CHANGES {
        for updated in [false, true] {
            if updated && name == "cleared" {
                continue;
            }
            let (mut ui, jobs, results) = power_live();
            ui.analyzer_update_live();
            finish(&jobs, &results, &mut plan, 0.0);
            ui.analysis_poll();
            next_record(&mut ui, 3.0);
            change(&mut ui);
            ui.now += 1.0;
            if updated {
                ui.analyzer_update_live();
                assert!(ui.azr.power.is_empty(), "{name}: the old rows go with the update");
            }
            finish(&jobs, &results, &mut plan, 0.0);
            ui.analysis_poll();
            assert!(ui.azr.power.is_empty(), "{name}, updated {updated}: {:?}", ui.azr.power);
            if updated {
                finish(&jobs, &results, &mut plan, 0.0);
                ui.analysis_poll();
                let rows = ui.azr.power.clone();
                assert_eq!(rows, inline_rows(&mut ui), "{name}: the new key's rows follow");
            }
        }
    }
}

// Break it catches: a late result that overwrites rows computed at once from a newer record (a menu, a replay frame).
#[test]
fn a_late_power_result_does_not_replace_rows_computed_at_once() {
    let (mut ui, jobs, results) = power_live();
    let mut plan = spectrum::Plan::default();
    ui.analyzer_update_live();
    next_record(&mut ui, 3.0);
    ui.last[0] = Some(power_record(4096, 4.0));
    ui.analyzer_update();
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert!(ui.azr.power[0].starts_with("Vrms 4.00 V"), "{:?}", ui.azr.power);
    assert!(jobs.try_recv().is_err(), "the older record no longer waits");
}

// Break it catches: readings left on the page while a source is missing, or brought back by the job still out.
#[test]
fn a_missing_power_source_clears_the_readings_at_once() {
    let (mut ui, jobs, results) = power_live();
    let mut plan = spectrum::Plan::default();
    ui.analyzer_update_live();
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    next_record(&mut ui, 3.0);
    ui.last[0].as_mut().unwrap().ch[1].clear();
    ui.analyzer_update_live();
    assert_eq!(ui.azr.power, ["CH2 is off: Switch on source in the menu"]);
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert_eq!(ui.azr.power, ["CH2 is off: Switch on source in the menu"]);
}

// Break it catches: a spectrum computed at once for another screen that drops the power record waiting, or power rows
// computed for it that drop the spectrum's.
#[test]
fn the_other_analysers_record_is_not_dropped_from_the_slot() {
    let (mut ui, jobs, results) = power_live();
    let mut plan = spectrum::Plan::default();
    ui.analyzer_update_live();
    next_record(&mut ui, 3.0);
    ui.spec_restart();
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert!(ui.azr.power[0].starts_with("Vrms 3.00 V"), "{:?}", ui.azr.power);

    ui.m.view = AView::Spectrum;
    ui.now += 1.0;
    ui.analyzer_update_live();
    ui.now += 1.0;
    ui.analyzer_update_live();
    ui.power_show(Vec::new());
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert_eq!(count(&ui), 2);
}

// Break it catches: `:POWer:ITEM?` answered from the page's rows or the job out instead of the record and settings now.
#[test]
fn power_queries_do_not_wait_for_or_repeat_the_thread() {
    let (mut ui, jobs, results) = power_live();
    let mut plan = spectrum::Plan::default();
    ui.analyzer_update_live();
    assert_eq!(ui.fact_power("VRMS", &[]), Ok(2.0));
    ui.m.pw_v = WaveId::Ch(1);
    let new = ui.fact_power("VRMS", &[]).unwrap();
    assert!(new < 1.0, "the new source's value while the old job is out: {new}");
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert_eq!(ui.fact_power("VRMS", &[]), Ok(new));
}

// Break it catches: a power update lost, or the page left to a dead thread.
#[test]
fn a_disconnected_thread_computes_power_in_the_frame_loop() {
    let (mut ui, jobs, results) = power_live();
    ui.analyzer_update_live();
    drop((jobs, results));
    ui.analysis_poll();
    assert!(ui.azr.bg.worker.is_none());
    ui.analyzer_update_live();
    assert!(ui.azr.power[0].starts_with("Vrms 2.00 V"), "{:?}", ui.azr.power);
}

// Break it catches: a reference's samples identified by the address of their buffer, so rows of the former contents are
// shown after the reference changed in place or another one took its memory.
#[test]
fn power_rows_of_former_reference_samples_are_dropped() {
    let (mut ui, jobs, results) = power_live();
    let mut plan = spectrum::Plan::default();
    let rec = power_record(4096, 2.0);
    let [v, i, ..] = rec.ch;
    ui.refs[0] = Some(RefWave::test(v, 1e-5, 0.0));
    ui.refs[1] = Some(RefWave::test(i, 1e-5, 0.0));
    (ui.m.pw_v, ui.m.pw_i) = (WaveId::Ref(0), WaveId::Ref(1));
    ui.analyzer_update_live();
    let samples = std::sync::Arc::make_mut(&mut ui.refs[0].as_mut().unwrap().v);
    samples.iter_mut().for_each(|x| *x *= 2.0);
    finish(&jobs, &results, &mut plan, 0.0);
    ui.analysis_poll();
    assert!(ui.azr.power.is_empty(), "{:?}", ui.azr.power);
}
