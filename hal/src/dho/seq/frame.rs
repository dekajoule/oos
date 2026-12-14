// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The read-out geometry: how many frames a batch or a segmented recording has, how many bytes a frame and a read
//! take (window, header, stream padding, FPGA compression), and dropping the padding again. Pure arithmetic on
//! `Settings` and `hz::Params`, no steps; a new size or limit of the read-out goes here, the steps that use it into
//! `State` in seq.rs. The read-out window, the padding and the compression (also a window under it, a crop) are
//! described in docs/protocols/.

use super::Settings;
use crate::dho::{acq, hz, scu};

/// Words (all channels) of the stamp play: 128, the smallest window of the stock raw export (record-play.md 7.1: a
/// TX length of 8 points becomes 128 / ratio).
pub const STAMP_WORDS: u32 = scu::MIN_PLAY_WORDS;
/// Bytes of the stamp play's read: the 16-byte frame header and `STAMP_WORDS` words.
pub const STAMP_BYTES: usize = 16 + 2 * STAMP_WORDS as usize;

/// Frames of a hardware segmented recording: `Segments::n`, at least 1, at most `hz::max_record_frames`; 0 without
/// segments, and 0 when no segment of that size fits below the reserved top (100 M and 125 M points).
pub fn record_frames(s: &Settings, p: &hz::Params) -> u32 {
    let max = hz::max_record_frames(p.seg);
    s.segments.filter(|_| max > 0).map_or(0, |g| g.n.clamp(1, max))
}

/// Frames of one batch: `Settings::frames`, at least 1, at most the frame ring (`max_frames`); 1 for play-last.
pub fn frames(s: &Settings, p: &hz::Params) -> u32 {
    if !s.play4 || s.la.is_some() {
        return 1;
    }
    s.frames.clamp(1, p.max_frames.max(1))
}

/// Frames at the start of a batch whose read-out is left out when the caller leaves them out unseen
/// (`Settings::lead_unread`): frame 0, the one the FPGA held across the arm, and frame 1, the first after it (issue #5,
/// docs/protocols/acquisition-start.md).
pub const UNREAD_LEAD: u32 = 2;

/// Longest batch that is read whole: a batch of more frames than this leaves `UNREAD_LEAD` unread (`unread_lead`). A
/// shorter one keeps the edge checks of frames 0 and 1 (issue #220), which need them read.
pub const UNREAD_OVER: u32 = 4;

/// Frames at the start of a batch of `count` recorded frames that its read-out leaves unread: `UNREAD_LEAD` where the
/// caller asked for it (`Settings::lead_unread`) and the batch is long, else 0. The type-4 play then starts at the
/// first frame after them (`read_steps_at`), and a read holds `count` less this many frames. Hardware average plays
/// every frame (its average sits on the play side, `read_steps`), play-last reads one, and the LA and a header read as
/// before.
pub fn unread_lead(s: &Settings, count: u32) -> u32 {
    let whole = !s.play4 || s.la.is_some() || s.header || matches!(s.mode, acq::Mode::Average { .. });
    if s.lead_unread && !whole && count > UNREAD_OVER {
        UNREAD_LEAD
    } else {
        0
    }
}

/// Bytes one frame of `frame` bytes takes in the C2H stream: the FPGA pads every frame of a play-out to 8 bytes (4
/// points at ratio 1). Unit 2026-11-04, 10 MHz sine, batches of 4..6 frames: 1250 points (100 ns/div) come at a
/// stride of 1252, 625 points at 628 (the phase is the same in every frame at that stride and walks by 2 / 3 samples a
/// frame at the unpadded one); 2500 points need no padding. Reading the unpadded length shifted every later frame
/// and left the padding in the stream for the next read.
pub fn frame_stride(frame: usize) -> usize {
    frame.div_ceil(8) * 8
}

/// Total bytes of a read of `frames` frames (`frame_stride` each).
pub fn read_len(frames: usize, frame: usize) -> usize {
    frames * frame_stride(frame)
}

/// Bytes of one frame in the read: the window of all interleaved channels (+ the 16-byte header in header mode).
pub fn frame_bytes(s: &Settings, p: &hz::Params) -> usize {
    let n = if compressed(s) { compressed_len(s, p) } else { window(s, p).0 };
    2 * (p.ratio * n) as usize + if s.header { 16 } else { 0 }
}

/// The stride of a frame of the smallest raw play (`scu::is_min_play`), None for any other read-out: the FPGA sends
/// `scu::MIN_PLAY_WORDS` words of all channels (and the header) a frame, more than the window's own bytes, and the
/// read takes them all (record-play.md 7.1). A compressed read sets its own TX length and has none.
pub(super) fn min_play_stride(s: &Settings, p: &hz::Params) -> Option<usize> {
    let play = 2 * scu::MIN_PLAY_WORDS as usize + if s.header { 16 } else { 0 };
    (!compressed(s) && scu::is_min_play(window(s, p).0 * p.ratio, p.ratio)).then(|| frame_stride(play))
}

/// Largest compression factor: 0x1170 holds k in bits 13:0, a larger value wraps (assumed).
pub const COMPRESS_K_MAX: u32 = 16383;

/// The compression factor `s.compress` as it is written: 1..=`COMPRESS_K_MAX`, and at most memsel / 8, so a read has at
/// least 8 points.
pub fn compress_k(s: &Settings, p: &hz::Params) -> u32 {
    s.compress.clamp(1, COMPRESS_K_MAX).min((p.memsel / 8).max(1))
}

/// The 0x1170 word for factor `k`: k > 1 enables the min/max path with k in bits 13:0; k <= 1 is the pass-through
/// word. Enable with k = 0 stalls the read (no C2H word at all, assumed), so it is never written.
pub fn compress_word(k: u32) -> u32 {
    match k.min(COMPRESS_K_MAX) {
        0 | 1 => 0x4000_0001,
        k => 0xc000_0000 | k,
    }
}

/// Points per channel after the FPGA compression (`compress_k`): the most whole multiples of 8 points (so whole min/max
/// pairs) whose samples lie inside the played window (`window`: the whole record, or an accepted crop), points x k <=
/// window points. The FPGA delivers exactly 0x11f0 points and waits for samples until it has them: asking for more than
/// the window holds stalls the read. The stock rounding up to 8 asked for 3912 points at k = 256 at 1 M (1 001 472
/// samples) and the c2h read timed out on the unit, while k = 128 (7816 points, 1 000 448 samples) still fitted the
/// 0x248 samples the window reads beyond the record (unitlab round 2).
pub fn compressed_len(s: &Settings, p: &hz::Params) -> u32 {
    let k = compress_k(s, p);
    (window(s, p).0 / k / 8 * 8).max(8)
}

/// Why a window under the FPGA compression (a crop) is not played: `window` plays the whole record instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CropRefused {
    /// the first point is not a multiple of 8 x k: the pairs would not be those of the whole record, nor whole groups
    /// of 8 points
    Misaligned { start: i64, step: u32 },
    /// the window reaches before the record or past its end
    Outside { start: i64, points: u32, memsel: u32 },
    /// fewer than 8 compressed points
    Short { points: u32, k: u32 },
    /// the read-out is not a plain one: Peak, the hardware average, the LA or hardware segments
    Mode,
}

impl std::fmt::Display for CropRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Misaligned { start, step } => write!(f, "crop from point {start} is not a multiple of {step}"),
            Self::Outside { start, points, memsel } => {
                write!(f, "crop of {points} points from point {start} is not inside the record of {memsel}")
            }
            Self::Short { points, k } => write!(f, "crop of {points} points holds fewer than 8 points at k {k}"),
            Self::Mode => f.write_str("no crop with Peak, the hardware average, the LA or hardware segments"),
        }
    }
}

/// Whether the window `s.window` is played under the compression `s.compress` (k > 1, type-4 play): its first point
/// (pre + at) is a multiple of 8 x k, so its pairs are those of the whole record from there and come in whole groups of
/// 8 points; it lies inside the record; it holds at least 8 compressed points; the read-out is a plain one (Normal, no
/// LA, no hardware segments). Ok without a window or without compression: nothing to check. A refused crop is
/// played as the whole record (`window`), the same as without the window.
pub fn crop_ok(s: &Settings, p: &hz::Params) -> Result<(), CropRefused> {
    let Some((n, at)) = s.window.filter(|_| compressed(s)) else {
        return Ok(());
    };
    if s.la.is_some() || s.segments.is_some() || !matches!(s.mode, acq::Mode::Normal) {
        return Err(CropRefused::Mode);
    }
    let (k, start) = (compress_k(s, p), p.pre as i64 + at);
    if start < 0 || start + n as i64 > p.memsel as i64 {
        return Err(CropRefused::Outside { start, points: n, memsel: p.memsel });
    }
    if start % (8 * k as i64) != 0 {
        return Err(CropRefused::Misaligned { start, step: 8 * k });
    }
    if n / k < 8 {
        return Err(CropRefused::Short { points: n, k });
    }
    Ok(())
}

/// A compressed read: k > 1 with the type-4 play.
fn compressed(s: &Settings) -> bool {
    s.compress > 1 && s.play4
}

/// Drops the stream padding behind every frame (`frame_stride`) in place: the frames end up back to back.
pub fn unpad(buf: &mut Vec<u8>, frame: usize) {
    let n = unpad_in(buf, frame);
    buf.truncate(n);
}

/// `unpad` on a slice: returns the bytes left at the front. Frames without padding (all live set-ups of oos-ui) cost
/// nothing.
pub fn unpad_in(buf: &mut [u8], frame: usize) -> usize {
    unpad_stride(buf, frame, frame_stride(frame))
}

/// `unpad_in` with frames `stride` bytes apart in the stream: keeps the first `frame` bytes of each.
pub(super) fn unpad_stride(buf: &mut [u8], frame: usize, stride: usize) -> usize {
    if frame == 0 || stride == frame {
        return buf.len();
    }
    let n = buf.len() / stride;
    for k in 1..n {
        buf.copy_within(k * stride..k * stride + frame, k * frame);
    }
    n * frame
}

/// (points per channel, first memory point) of the read-out window. Under the compression only a crop `crop_ok`
/// accepts is played; any other window plays the whole record, so the TX length never asks for more than it holds.
pub fn window(s: &Settings, p: &hz::Params) -> (u32, u32) {
    match s.window.filter(|_| crop_ok(s, p).is_ok()) {
        Some((n, at)) => {
            let n = n.min(p.memsel);
            (n, (p.pre as i64 + at).clamp(0, (p.memsel - n) as i64) as u32)
        }
        None => (p.memsel, 0),
    }
}
