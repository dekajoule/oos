// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The live spectrum's thread driven by the test (`Worker::manual`): the test takes each job, runs it with `run` and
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
    let waited = jobs.try_recv().expect("the newest record goes next");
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
