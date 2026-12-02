// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The raw reads of a deep record's screen window for the mean-type measurements (deepmeas.rs): what the UI asks for
//! and how often the thread may read.

/// Least time between two raw deep reads while running, for a read of up to `PERIOD_BYTES`; a larger read waits
/// longer in proportion (`period`). On the DHO924S a raw read cost about 3 % of the records per MiB read once a second
/// (10 M at 1 ms/div, 20 MiB: a third of the records at once a second; verified on the unit 2026-11-15): so a read
/// costs at most about 6 % of them and of the screen rate.
pub const PERIOD: std::time::Duration = std::time::Duration::from_secs(1);
/// Raw bytes a read may have to be due every `PERIOD`.
pub const PERIOD_BYTES: usize = 2 << 20;
/// Largest raw read of one frame (all channels): 24 MiB, 12 M points of one channel, six C2H reads of 4 MiB. A
/// screen window above it keeps the pair measurement (mean-type values NaN).
pub const MAX_BYTES: usize = 24 << 20;
/// Least margin of a raw deep window on each side of the screen, and around the trigger point.
pub const MIN_MARGIN: i64 = 4096;

/// Points per channel below which a raw deep read of `lanes` interleaved lanes (`hz::ratio`) stays within `MAX_BYTES`.
pub fn cap(lanes: usize) -> i64 {
    (MAX_BYTES / (2 * lanes.max(1))) as i64 + 1
}

/// The margin on each side of a `screen` of points when the quarter-screen one makes the window `cap` points or more:
/// what `cap` leaves beyond the screen, less 16 points for the rounding to multiples of 8, at least `MIN_MARGIN`; None
/// when not even that fits. Two lanes at 10 M and 1 ms/div: a 6.25 M point screen, quarter-screen margins made 9.4 M
/// points (37.5 MB), these about 20 k each side.
pub fn narrow_margin(screen: i64, cap: i64) -> Option<i64> {
    let m = (cap - screen) / 2 - 16;
    (m >= MIN_MARGIN).then_some(m)
}

/// Points of a screen of ten divisions of `tdiv` at `rate`.
pub fn screen(tdiv: f64, rate: f64) -> i64 {
    (tdiv * 10.0 * rate).ceil() as i64
}

/// A deep record read through the compression, as the raw window is chosen for it. The acquisition's plan and the UI
/// (a pair frame of the record) both know exactly these: the screen and the record in points, the trigger point
/// rounded down to the compression's step `k` (a pair frame counts it in steps of `k`), and the lanes read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deep {
    pub screen: i64,
    pub memsel: i64,
    /// trigger point, a multiple of `k`: the trigger lies in `pre..pre + k`
    pub pre: i64,
    pub k: i64,
    /// interleaved lanes (`hz::ratio`): the channels acquired, the trigger source among them, three read as four
    pub lanes: usize,
}

/// The raw window of a deep record for the mean-type measurements, as (first point, points): the one decision the
/// acquisition's plan reads by (`deep_raw_settings`) and the UI holds the pair records for (`deepmeas::hold`). The
/// screen with a quarter screen each side (`window`), else the whole record when it fits, else the screen with
/// `narrow_margin`; always the trigger point and `MIN_MARGIN` around it, fewer than `cap` points. None: no raw read
/// (a trigger far off the screen, a screen beyond the budget).
pub fn raw_window(d: Deep) -> Option<(i64, i64)> {
    let cap = cap(d.lanes);
    window(d, (d.screen / 4).max(MIN_MARGIN), cap)
        .or_else(|| (d.memsel < cap).then_some((0, d.memsel)))
        .or_else(|| narrow_margin(d.screen, cap).and_then(|m| window(d, m, cap)))
}

/// The part of the record around the screen (the record centred on it) with `margin` points each side, widened to
/// `MIN_MARGIN` points around the trigger point (a delay moves the screen away from it), as (first point, points): a
/// multiple of 8 points like the stock TX length, inside the record, fewer than `cap` points.
pub fn window(d: Deep, margin: i64, cap: i64) -> Option<(i64, i64)> {
    let mid = d.memsel / 2;
    let lo = ((mid - d.screen / 2 - margin).min(d.pre - MIN_MARGIN).max(0)) / 8 * 8;
    let hi = (mid + d.screen / 2 + margin).max(d.pre + d.k - 1 + MIN_MARGIN).min(d.memsel);
    let n = (hi - lo + 7) / 8 * 8;
    (n < cap && lo + n <= d.memsel).then_some((lo, n))
}

/// What the UI asks of the acquisition thread (`Shared::deep_raw`): raw deep reads, for every batch (`every`, Single:
/// the one record is the answer) or at most once per `PERIOD`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    pub every: bool,
}

/// Least time between two raw deep reads of `bytes`: `PERIOD` per `PERIOD_BYTES`, at least `PERIOD`.
pub fn period(bytes: usize) -> std::time::Duration {
    PERIOD.mul_f64((bytes as f64 / PERIOD_BYTES as f64).max(1.0))
}

/// The acquisition thread's rate limit: a raw deep read of `bytes` is due for every batch with `every`, else when its
/// `period` has passed since the last (or none was made). `last` and `now` are microseconds of the loop's clock.
pub fn due(w: Want, last: Option<u64>, now: u64, bytes: usize) -> bool {
    w.every || last.is_none_or(|t| std::time::Duration::from_micros(now.saturating_sub(t)) >= period(bytes))
}
