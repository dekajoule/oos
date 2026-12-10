// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The read-out of a long batch starts after the frames its caller leaves out unseen (`Settings::lead_unread`, frames 0
//! and 1 of a batch of more than `UNREAD_OVER`, issue #5) against the simulated unit: the same batch read whole and
//! read without them, frame for frame. Break it catches: a read that still plays or carries them (the link and the FPGA
//! spend their time on frames nobody uses), a start of the play off by one (every frame shifted, the newest lost), a
//! read of a short batch that skips frames whose edge checks need them (issue #220), a hardware average or play-last
//! read that skips frames, or bytes of the play left in the stream.

use oos_hal::dho::bus::DmaBuf;
use oos_hal::dho::seq::{acquire_batch_on, frame_bytes, unread_lead, Settings, State, UNREAD_LEAD, UNREAD_OVER};
use oos_hal::dho::sim::{unit, Event, Scene, View};
use std::io::Read;

const US: i128 = 1_000_000_000;

/// (V/div, offset) of CH1..CH4.
const CAL: [(f64, f64); 4] = [(0.1, 0.0), (0.2, 0.05), (0.5, -0.1), (1.0, 0.0)];

/// A signal that differs from record to record: the phase of a sine drifts with the time of the trigger, so a frame
/// shifted by one is not the frame before.
fn signal(c: usize, t: f64) -> f64 {
    0.3 * (2.0 * std::f64::consts::PI * (1.7e6 + 0.3e6 * c as f64) * t).sin()
}

/// One batch of `frames` records of `base`, read out by the simulated unit: the count it returned, the bytes the read
/// put in `dma`, the frames the unit played, and whether the stream was empty after it.
fn batch(base: &Settings, frames: u32) -> (u32, Vec<u8>, (u32, u32), bool, usize) {
    let s = Settings { frames, ..base.clone() };
    let mut st = State::handover(s.mask, None);
    let p = st.configure(&s, None, None).unwrap().1;
    let record_fs = p.memsel as i128 * p.dot_fs as i128;
    let view = View { cal: CAL, dot_fs: p.dot_fs as i128, pre: p.pre, post: p.post };
    // a trigger every record and a half: each frame of the batch is a whole record after the one before
    let scene = Scene {
        volts: Box::new(signal),
        la: None,
        first_fs: US,
        period_fs: Some(record_fs * 3 / 2),
        auto_fs: None,
        view,
    };
    let (u, mut bar, mut c2h, mut clock) = unit(scene);
    let mut dma = DmaBuf::new();
    let got = acquire_batch_on(
        &mut st,
        &s,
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
    .unwrap_or_else(|e| panic!("{}\n{}", e, u.borrow().trace_text()));
    let played = u
        .borrow()
        .trace
        .iter()
        .rev()
        .find_map(|e| match e {
            Event::Played { first, last, .. } => Some((*first, *last)),
            _ => None,
        })
        .expect("a play");
    let empty = c2h.read(&mut [0u8; 1]).is_err();
    (got, dma.data().to_vec(), played, empty, frame_bytes(&s, &p))
}

/// The rule's numbers as the board and issue #5 state them: frames 0 and 1, in a batch of more than four frames.
#[test]
fn the_rule_is_frames_0_and_1_of_a_batch_of_more_than_four() {
    assert_eq!((UNREAD_LEAD, UNREAD_OVER), (2, 4));
}

#[test]
fn a_long_batch_is_read_after_the_frames_left_out_unseen() {
    // 1 and 4 channels, raw and under the live compression, a crop of the record
    let cases = [
        Settings { mask: 1, tdiv: 1e-6, depth: 0, window: None, ..Settings::default() },
        Settings { mask: 0xf, tdiv: 200e-9, depth: 0, window: None, ..Settings::default() },
        Settings { mask: 0xf, tdiv: 10e-6, depth: 100_000, compress: 7, window: None, ..Settings::default() },
        Settings {
            mask: 3,
            tdiv: 5e-6,
            depth: 100_000,
            compress: 15,
            window: Some((60_000, -30_000)),
            ..Settings::default()
        },
    ];
    for base in cases {
        for frames in [UNREAD_OVER + 1, 8, 13] {
            let what = format!("mask {:#x} k {} frames {}", base.mask, base.compress, frames);
            let whole = batch(&base, frames);
            let left = batch(&Settings { lead_unread: true, ..base.clone() }, frames);
            assert_eq!(whole.0, frames, "{}: every frame recorded is counted", what);
            assert_eq!(whole.2, (0, frames - 1), "{}: the read of the whole batch plays them all", what);
            // the count is the recorded one, the read starts after the frames left out
            assert_eq!(left.0, frames, "{}: the count is of the frames recorded", what);
            assert_eq!(left.2, (UNREAD_LEAD, frames - 1), "{}: played from frame {}", what, UNREAD_LEAD);
            let fb = whole.4;
            assert_eq!(left.1.len(), (frames - UNREAD_LEAD) as usize * fb, "{}: only the others are carried", what);
            assert_eq!(left.1, whole.1[UNREAD_LEAD as usize * fb..], "{}: the frames after them are the same", what);
            assert!(whole.3 && left.3, "{}: nothing of the play left in the stream", what);
        }
    }
}

#[test]
fn a_short_batch_the_average_and_the_play_last_read_are_read_whole() {
    let base = Settings { mask: 1, tdiv: 1e-6, depth: 0, window: None, lead_unread: true, ..Settings::default() };
    // up to `UNREAD_OVER` frames: their edge checks (issue #220) need frames 0 and 1
    for frames in 1..=UNREAD_OVER {
        let left = batch(&base, frames);
        assert_eq!((left.0, left.2), (frames, (0, frames - 1)), "{} frames read whole", frames);
        assert_eq!(left.1.len(), frames as usize * left.4, "{} frames carried", frames);
        assert_eq!(unread_lead(&base, frames), 0);
    }
    // the average plays every frame (its average sits on the play side), play-last reads one, a header and the LA as
    // before
    let long = UNREAD_OVER + 3;
    let average = Settings { mode: oos_hal::dho::acq::Mode::Average { count: 8 }, ..base.clone() };
    let nothing = [
        Settings { play4: false, ..base.clone() },
        Settings { header: true, ..base.clone() },
        Settings { lead_unread: false, ..base.clone() },
        average,
    ];
    for s in nothing {
        assert_eq!(unread_lead(&s, long), 0, "{:?}", (s.play4, s.header, s.lead_unread, s.mode));
    }
    assert_eq!(unread_lead(&base, long), UNREAD_LEAD);
    assert_eq!(unread_lead(&base, UNREAD_OVER + 1), UNREAD_LEAD);
    assert_eq!(unread_lead(&base, UNREAD_OVER), 0);
}
