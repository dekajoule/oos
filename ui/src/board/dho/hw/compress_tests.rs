// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The live compression's factor for the record of a view (`settings::live_compress`, `policy::compress::k_min`).

use super::plan::batch_plan;
use super::settings::settings;
use crate::model::*;
use oos_hal::dho::hz;

// Break it catches: a record whose raw frames are large left raw from `K_MIN_LARGE` (4 channels at 10 us/div: the
// fork's release compressed it at k 7 and used 887 records/s on the DHO924S, this tree read it raw and used 478), one
// compressed below it (4 ch 5 us/div, k 3: not measured on a large frame), or a short record left raw from `K_MIN`
// (1 ch 1 us/div, Display Auto, k 3: 7,957 records/s against 6,706 raw on the DHO924S with the played window).
#[test]
fn a_large_raw_frame_compresses_from_k_min_large() {
    use crate::board::policy::compress::{K_MIN, K_MIN_LARGE, LARGE_FRAME_BYTES};
    let plan = |tdiv: f64, channels: usize| {
        let mut m = Model {
            dots: Dots::Auto,
            tscale: tscales().iter().position(|&t| (t as f64 - tdiv).abs() < tdiv * 1e-6).unwrap(),
            ..Default::default()
        };
        for c in 0..channels {
            m.ch[c].on = true;
        }
        // the raw plan to compare with: the switch off for this thread (on by default)
        crate::board::policy::compress::force(Some(false));
        let raw = settings(&m, false);
        crate::board::policy::compress::force(None);
        let s = settings(&m, false);
        let p = hz::prep(s.mask, oos_hal::dho::seq::tdiv_fs(s.tdiv), s.depth, 0);
        let (b, r) = (batch_plan(&s, &p), batch_plan(&raw, &p));
        (b.compress, oos_hal::dho::seq::frame_bytes(&raw, &p), b.frames, r.frames)
    };
    let (k, raw_bytes, frames, raw_frames) = plan(10e-6, 4);
    // 281 kB a raw frame, 14 a batch read; 99 at k 7
    assert!(raw_bytes >= LARGE_FRAME_BYTES && k == K_MIN_LARGE, "4 ch 10 us/div: k {k}");
    assert!(frames > 4 * raw_frames, "4 ch 10 us/div: {frames} frames a batch against {raw_frames} raw");
    // 2 ch 5 us/div: 141 kB, 28 a batch raw, 199 at k 7; 4 ch 5 us/div (k 3) stays raw
    assert_eq!(plan(5e-6, 2).0, K_MIN_LARGE);
    assert_eq!(plan(5e-6, 4).0, 1);
    // short records from K_MIN: 1 ch 1 us/div k 3, 2 us/div k 6, 2 ch 2 us/div k 3; 2 ch 1 us/div (6.25 samples per
    // column) stays raw
    for (t, c, want) in [(1e-6, 1, K_MIN), (2e-6, 1, 6), (2e-6, 2, K_MIN), (1e-6, 2, 1)] {
        let (k, raw_bytes, _, _) = plan(t, c);
        assert!(raw_bytes < LARGE_FRAME_BYTES && k == want, "{c} ch {t} s/div: k {k}, {raw_bytes} bytes");
    }
}
