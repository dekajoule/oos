// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Tests of the software average's native record (#671): what the measurements read in Average, its alignment at the
//! trigger, the depth limit and the start over at a new depth. The screen's average is in `acquisition_tests.rs`, its
//! thin trace on a dense record and the zone trigger on the records it folds here.

/// A frame of a 1 V sine of `per` samples a period rising through 0 V at sample `pre`, plus `noise` volts at most of
/// noise from `seed`: 12.5 k points at 0.8 ns (1 us/div).
fn sine_frame(seq: u64, pre: usize, per: f64, noise: f32, seed: &mut u64) -> crate::board::Frame {
    let v = (0..12_500)
        .map(|k| {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let n = ((*seed >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 2.0 * noise;
            (2.0 * std::f64::consts::PI * (k as f64 - pre as f64) / per).sin() as f32 + n
        })
        .collect();
    crate::board::Frame {
        seq,
        dt: 0.8e-9,
        pre,
        ch: [v, Vec::new(), Vec::new(), Vec::new()],
        acq: (1.25e9, 12_500),
        ..Default::default()
    }
}

/// The peak-to-peak of the samples the measurements read on CH1 (`measurement_channel_samples`), and whether the
/// frame's own summaries (`basic`) are still there.
fn measured_vpp(ui: &super::Ui) -> (f32, bool) {
    let rec = ui.last[0].as_ref().unwrap();
    let (s, _, _) = ui.measurement_channel_samples(rec, 0).unwrap();
    let (lo, hi) = oos_dsp::kernels::min_max(s);
    (hi - lo, rec.raw.as_ref().unwrap().frame.basic[0].valid)
}

/// The measurements read the software average of the native records (#671): on a noisy sine Pk-pk falls towards the
/// clean 2 V as the count grows, the frame's summaries are dropped (they would be the newest frame's), and Normal reads
/// the newest frame as before. Breaks it catches: a measurement of the newest frame in Average (the stock's readings
/// follow its average, DHO804 2026-11-29), and summaries that no longer match the samples.
#[test]
fn average_measures_the_average_of_the_native_records() {
    use super::*;
    let vpp_after = |acq: AcqMode, count: u32| {
        let shared: crate::board::HwShared = Default::default();
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        ui.m.tscale = tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-12).unwrap();
        (ui.m.acq, ui.m.avg_count, ui.m.run, ui.m.trig_level) = (acq, count, RunState::Run, 0.0);
        let mut seed = 7;
        for k in 1..=64 {
            let mut f = sine_frame(k, 6250, 125.0, 0.25, &mut seed);
            f.basic[0] = crate::board::BasicStats::of(&f.ch[0]);
            shared.lock().unwrap().queue.push_back(f);
            ui.step(0.05);
        }
        measured_vpp(&ui)
    };
    let (normal, basic) = vpp_after(AcqMode::Normal, 2);
    assert!(normal > 2.4 && basic, "Normal: {normal} V, the newest frame with its summaries");
    let (avg4, basic) = vpp_after(AcqMode::Average, 4);
    let (avg64, _) = vpp_after(AcqMode::Average, 64);
    assert!(!basic, "the newest frame's summaries kept in Average");
    assert!(avg4 < normal - 0.1 && avg64 < avg4 - 0.1 && avg64 < 2.15, "Pk-pk {normal} / {avg4} / {avg64} V");
}

/// The native records are blended at the trigger point the screen record is aligned at, not at the sample index:
/// frames whose hardware trigger lies a few samples apart average to the same sine. Break it catches: an average of
/// the samples by index, which on a 62.5 MHz sine (20 samples a period) with the trigger 3 samples apart loses a
/// good part of its amplitude.
#[test]
fn average_aligns_the_native_records_at_the_trigger() {
    use super::*;
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.tscale = tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-12).unwrap();
    (ui.m.acq, ui.m.avg_count, ui.m.run, ui.m.trig_level) = (AcqMode::Average, 4, RunState::Run, 0.0);
    let mut seed = 1;
    for (k, pre) in [6250, 6253, 6247, 6252].into_iter().enumerate() {
        shared.lock().unwrap().queue.push_back(sine_frame(k as u64 + 1, pre, 20.0, 0.0, &mut seed));
        ui.step(0.05);
    }
    let (vpp, _) = measured_vpp(&ui);
    assert!((vpp - 2.0).abs() < 0.02, "Pk-pk {vpp} V");
}

/// Average takes records up to 1 M points (`AVG_MAX_DEPTH`): a deeper choice reads back as 1 M and the menu shows it,
/// as the stock firmware does with two and four channels (DHO804, 2026-11-30); Normal keeps it. Above 1 M the screen
/// gets min/max pairs, not the samples the average folds. Break it catches: a deep record in Average (whose
/// measurements would be the newest pairs), and a limit that drifts from the depth read raw.
#[test]
fn average_limits_the_depth_to_the_samples_read_raw() {
    use super::*;
    assert_eq!(AVG_MAX_DEPTH, crate::board::policy::compress::MAX_DEPTH as u64);
    let mut ui = Ui::new(Source::Demo { t: 0.0 });
    ui.m.mdepth = mdepths().iter().position(|d| d.0 == "10M").unwrap();
    assert_eq!(ui.m.srate_depth().1, 10_000_000);
    assert_eq!(ui.value(Item::AcqDepth), "10M");
    ui.m.acq = AcqMode::Average;
    assert_eq!(ui.m.srate_depth().1, 1_000_000);
    // the row keeps the choice, so the picker finds it (the applied depth is #722's `value_shown`)
    assert_eq!(ui.value(Item::AcqDepth), "10M");
    ui.select_option(Item::AcqDepth, "100k");
    assert_eq!(mdepths()[ui.m.mdepth].0, "100k");
    assert_eq!(ui.value(Item::AcqDepth), "100k");
}

/// A record of another depth starts the native average over, as a new view starts the screen's: the next records
/// are blended at 1/k from it. Break it catches: a depth change that leaves the newest single record as the average,
/// blended at 1/count after it, so the measurements show the noise of one record for a long time (#716 review).
#[test]
fn average_starts_the_native_record_over_at_a_new_depth() {
    use super::*;
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.tscale = tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-12).unwrap();
    (ui.m.acq, ui.m.avg_count, ui.m.run, ui.m.trig_level) = (AcqMode::Average, 64, RunState::Run, 0.0);
    let mut seed = 7;
    for k in 1..=80 {
        let mut f = sine_frame(k, 6250, 125.0, 0.25, &mut seed);
        if k > 64 {
            // the same view at half the depth: half the samples, twice the interval
            f.ch[0] = f.ch[0].iter().step_by(2).copied().collect();
            (f.dt, f.pre, f.acq) = (1.6e-9, 3125, (625e6, 6250));
        }
        shared.lock().unwrap().queue.push_back(f);
        ui.step(0.05);
    }
    let (vpp, _) = measured_vpp(&ui);
    assert_eq!(ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.ch[0].len(), 6250);
    assert!(vpp < 2.2, "Pk-pk {vpp} V after 16 records at the new depth");
}

/// A noisy sine in Average at 1 us/div (3.5 samples a point) is drawn as a thin trace: the points are point samples, so
/// their noise falls with the count, on the record path and on the queued frames' fold alike. Break it catches: a dense
/// record folded into min/max pairs on any route, whose average is a band as wide as the noise.
#[test]
fn average_of_a_dense_noisy_sine_is_a_thin_trace() {
    use super::*;
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.tscale = tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-12).unwrap();
    (ui.m.acq, ui.m.avg_count, ui.m.run, ui.m.trig_level) = (AcqMode::Average, 16, RunState::Run, 0.0);
    // CH1 a 1 MHz sine with 0.25 V of noise, CH2 the same sine clean: the trigger on CH2 does not move with the noise
    (ui.m.trig_src, ui.m.ch[1].on) = (1, true);
    let mut seed = 5;
    for k in 1..=48u64 {
        let mut f = sine_frame(k, 6250, 1250.0, 0.25, &mut seed);
        f.ch[1] = sine_frame(k, 6250, 1250.0, 0.0, &mut seed).ch[0].clone();
        shared.lock().unwrap().queue.push_back(f);
        // the first 16 one by one, then 8 a step
        if k <= 16 || k % 8 == 0 {
            ui.step(0.05);
        }
    }
    let rec = ui.last[0].as_ref().unwrap();
    assert!(!rec.pairs, "min/max pairs");
    let off: Vec<f64> = rec.ch[0]
        .iter()
        .enumerate()
        .filter(|(_, y)| y.is_finite())
        .map(|(k, &y)| y as f64 - (std::f64::consts::TAU * (rec.t0 + k as f64 * rec.dt) / 1e-6).sin())
        .collect();
    let rms = (off.iter().map(|d| d * d).sum::<f64>() / off.len() as f64).sqrt();
    // the lit rows of each column of the picture
    let (w, h) = (ui.ph.w, ui.ph.h);
    let mut rows: Vec<usize> = (0..w).map(|x| (0..h).filter(|&r| ui.ph.map[0][r * w + x] > 0).count()).collect();
    rows.sort_unstable();
    // min/max pairs: 0.19 V rms and 25 rows (half a division); point samples: 0.02 V and 3 rows
    assert!(off.len() > 3000 && rms < 0.06, "{rms} V rms off the sine");
    assert!(rows[w / 2] <= 8, "a band of {} rows", rows[w / 2]);
}

/// The zone trigger in Average reads the extremes of each record before the average folds it: a 5 ns pulse at 27.8
/// samples a point (10 us/div at 1 ns) at another place in each of 100 records, a zone over its top. "Must intersect"
/// takes all 100, "must not intersect" none, as in Normal; the picture of the Average stays point-sampled. Break it
/// catches: the zone read the Average's point samples, which miss the pulse between two points, and "must intersect"
/// took 18 of 100.
#[test]
fn a_zone_in_average_reads_the_extremes_of_each_record() {
    use super::*;
    let run = |acq: AcqMode, inside: bool| {
        let shared: crate::board::HwShared = Default::default();
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        ui.m.tscale = tscales().iter().position(|&x| (x - 10e-6).abs() < 1e-12).unwrap();
        (ui.m.acq, ui.m.avg_count, ui.m.run, ui.m.trig_level) = (acq, 16, RunState::Run, 10.0);
        // a box over the top of the pulse, 20.0 to 20.2 us after the trigger
        ui.m.zones[0] = crate::zone::Zone { on: true, src: 0, inside, pts: vec![(19.9e-6, 1.5), (20.3e-6, 0.5)] };
        for k in 0..100u64 {
            let mut v = vec![0.0; 200_000];
            let at = 120_000 + (k as usize * 11) % 200;
            v[at..at + 5].fill(1.0);
            let ch = [v, Vec::new(), Vec::new(), Vec::new()];
            let f = crate::board::Frame {
                seq: k + 1,
                dt: 1e-9,
                pre: 100_000,
                ch,
                acq: (1e9, 200_000),
                ..Default::default()
            };
            shared.lock().unwrap().queue.push_back(f);
            ui.step(0.05);
        }
        if let Some(r) = ui.last[0].as_ref() {
            assert_eq!((r.point_sampled, r.pairs), (acq == AcqMode::Average, acq != AcqMode::Average), "{acq:?}");
        }
        (ui.counts.records, ui.zone_trig.drops)
    };
    for acq in [AcqMode::Normal, AcqMode::Average] {
        assert_eq!(run(acq, true), (100, 0), "{acq:?}: must intersect");
        assert_eq!(run(acq, false), (0, 100), "{acq:?}: must not intersect");
    }
}
