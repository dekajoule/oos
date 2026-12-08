// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! A crop under the FPGA compression (record-play.md, "Cropped compressed play") against the simulated unit: a batch
//! read with a crop (`Settings::window` with `compress` > 1, `seq::crop_ok`), then the same frames played again whole
//! through the same compression. Break it catches: pairs of a crop that are not the whole record's from its first point
//! (a start off the 8 x k grid, another k for the crop), a read that leaves bytes of the play in the stream or waits for
//! more than the crop holds, or a crop that is not the part of the record it names.

use oos_hal::dho::bus::DmaBuf;
use oos_hal::dho::seq::{
    self, acquire_batch_on, compress_k, compressed_len, crop_ok, deinterleave, execute_bus, frame_bytes, Settings,
    State,
};
use oos_hal::dho::sim::{unit, Scene, View};
use std::io::Read;

const US: i128 = 1_000_000_000;

/// (V/div, offset) of CH1..CH4.
const CAL: [(f64, f64); 4] = [(0.1, 0.0), (0.2, 0.05), (0.5, -0.1), (1.0, 0.0)];

/// A sine per channel with a faster one on top and a step every 3.7 us: extremes that move inside every block.
fn signal(c: usize, t: f64) -> f64 {
    let f = 1e6 * (c as f64 + 1.0);
    let tau = 2.0 * std::f64::consts::PI;
    let step = if (t / 3.7e-6).floor() as i64 % 2 == 0 { 0.05 } else { -0.05 };
    0.25 * (tau * f * t).sin() + 0.04 * (tau * 37.3e6 * t).sin() + step
}

#[test]
fn a_cropped_play_is_the_whole_play_from_its_first_point() {
    // (channels, time/div, depth, k, frames): 100 k and 1 M points, 1, 2 and 4 channels, k 3, 7, 15 and 31
    let cases = [
        (1u32, 10e-6, 100_000, 15u32, 3u32),
        (1, 10e-6, 100_000, 3, 2),
        (3, 10e-6, 100_000, 7, 3),
        (0xf, 10e-6, 100_000, 31, 2),
        (0xf, 10e-6, 100_000, 7, 1),
        (1, 100e-6, 1_000_000, 31, 1),
        (3, 100e-6, 1_000_000, 15, 1),
    ];
    for (mask, tdiv, depth, k, frames) in cases {
        let base = Settings { mask, tdiv, depth, frames, compress: k, window: None, ..Settings::default() };
        let mut st = State::handover(mask, None);
        let p = st.configure(&base, None, None).unwrap().1;
        let what = format!("mask {:#x} k {} memsel {}", mask, k, p.memsel);
        // a screen's worth around the trigger point, on the 8 x k grid
        let step = 8 * k as i64;
        let lo = ((p.pre as i64 - p.memsel as i64 / 5).max(0) / step * step) as u32;
        let n = (2 * p.memsel / 5).min(p.memsel - lo);
        let crop = Settings { window: Some((n, lo as i64 - p.pre as i64)), ..base.clone() };
        assert_eq!(crop_ok(&crop, &p), Ok(()), "{}", what);
        assert_eq!(compress_k(&crop, &p), k, "{}", what);
        let len = compressed_len(&crop, &p) as usize;

        let record_fs = p.memsel as i128 * p.dot_fs as i128;
        let view = View { cal: CAL, dot_fs: p.dot_fs as i128, pre: p.pre, post: p.post };
        // a trigger every two records: each frame of the batch is a whole record after the one before
        let (first_fs, period_fs) = (US, Some(2 * record_fs));
        let scene = Scene { volts: Box::new(signal), la: None, first_fs, period_fs, auto_fs: None, view };
        let (u, mut bar, mut c2h, mut clock) = unit(scene);
        let mut dma = DmaBuf::new();
        // on the unit's virtual clock: the wait for a record of milliseconds takes no wall time
        let got = acquire_batch_on(
            &mut st,
            &crop,
            &p,
            &mut bar,
            &mut c2h,
            &mut dma,
            &mut clock,
            false,
            1000,
            |_| {},
            || false,
            || false,
        )
        .unwrap_or_else(|e| panic!("{}: {}\n{}", what, e, u.borrow().trace_text()));
        assert_eq!(got, frames, "{}", what);
        let fb = frame_bytes(&crop, &p);
        assert_eq!(fb, 2 * p.ratio as usize * len, "{}", what);
        assert_eq!(dma.data().len(), frames as usize * fb, "{}: the read is the crop's frames", what);
        assert!(c2h.read(&mut [0u8; 1]).is_err(), "{}: nothing of the play left in the stream", what);
        let cropped = dma.data().to_vec();

        for f in 0..frames {
            let mut whole = DmaBuf::new();
            execute_bus(&st.reread_steps(&base, &p, f), &mut bar, &mut c2h, &mut whole, |_| {}).unwrap();
            assert_eq!(whole.data().len(), frame_bytes(&base, &p), "{}", what);
            let a = deinterleave(&cropped[f as usize * fb..(f as usize + 1) * fb], mask);
            let b = deinterleave(whole.data(), mask);
            let at = lo as usize / k as usize;
            for c in (0..4).filter(|c| mask & (1 << c) != 0) {
                assert_eq!(a[c].len(), len, "{} frame {} CH{}", what, f, c + 1);
                assert!(b[c].len() >= at + len, "{} frame {} CH{}: the whole play ends early", what, f, c + 1);
                assert!(a[c] == b[c][at..at + len], "{} frame {} CH{}: pairs differ from point {}", what, f, c + 1, lo);
            }
        }
        // a crop one group off the grid is refused and played whole, as without the window
        let off = Settings { window: Some((n, lo as i64 + 8 - p.pre as i64)), ..base.clone() };
        assert!(crop_ok(&off, &p).is_err(), "{}", what);
        assert_eq!(seq::window(&off, &p), (p.memsel, 0), "{}", what);
    }
}
