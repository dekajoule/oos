// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The live compression (compress.rs): when a record holds many more samples than the screen has columns, the FPGA
//! delivers min/max pairs instead of every sample. Its switch, its limits and its factor.

use crate::model::*;

/// Compressed points per screen column the factor aims at: two min/max pairs, so a pair never stands for more than
/// half a column and the column boundaries cut at most a quarter column of samples into the wrong column.
pub const POINTS_PER_COLUMN: f64 = 4.0;
/// Screen columns the factor is computed for (the stock 1000; the trace map is at most this wide).
pub const SCREEN_COLUMNS: f64 = 1000.0;
/// Smallest factor worth a compressed read; below it every sample is read. A compressed batch has fixed costs a raw one
/// has not: it is not armed ahead (`hw::prearm_keeps_replay`), its newest frame is read a second time raw every
/// `RAW_PERIOD`, and the FPGA still plays every sample of the record (assumed). Only the payload shrinks, by k. On the
/// DHO924S, 1 ch 1 us/div (14 k points, Display Auto) used 7,957 records/s with a floor of 3 against 6,706 raw at
/// k 1, +19 % (main 6,763; 2026-12-09, the locked cadence of #1022, the played window on, one unit, this view only);
/// Dots On stays raw at every floor (`allowed`: 5,739, main 5,923). The fork's floor 2 used 8,503 there. The run of
/// 2026-12-07 (free-running, the whole record played) had lost 20 % at k 3, hence the floor of 12 until then. Not yet
/// measured with this floor: the other short records of k 3 to 11 (1 ch 2 us/div, 2 ch 2 us/div, the fine time base),
/// 4 channels, and k 3 with `acq.play_window = off`. A large raw frame has its own floor (`K_MIN_LARGE`, `k_min`). A
/// factor above 1 also needs `gains`, and Dots On never compresses (`allowed`). The floor is the owner's decision of
/// 2026-12-09 for speed, with those views unmeasured: ADR 0114; `acq.compress.k_min = 12` gives the old floor back.
pub const K_MIN: u32 = 3;
/// Smallest factor for a record whose raw frames are large (`LARGE_FRAME_BYTES`): there a raw batch holds few frames,
/// each with the batch's fixed costs, and the factor buys frames per read. The fork's release v0.2.2 compressed 4 ch
/// 10 us/div at k 7 and used 887 records/s on the DHO924S (2026-12-08, parity gate, Dots Auto), this tree read it raw
/// (k 7 below the floor of 12 then) and used 478; its raw frame is 281 kB, 14 a batch. Since `K_MIN` is 3 this floor
/// is the higher one: a large record of k 3 to 6 (4 ch 5 us/div, k 3) stays raw, as before; k 3 on a large frame is
/// not measured.
pub const K_MIN_LARGE: u32 = 7;
/// Raw frame bytes from which a record counts as large for `K_MIN_LARGE`: a batch read (4 MB, `hw::batch_plan`)
/// holds at most 32 such frames. Between the 56 kB of 1 ch 2 us/div (71 a batch, raw) and the 141 kB of 1 ch 5 us/div
/// (28 a batch, +56 % compressed).
pub const LARGE_FRAME_BYTES: usize = 125_000;
/// Largest factor: 0x1170 holds k in bits 13:0 (`seq::COMPRESS_K_MAX`; larger values wrap, assumed).
pub const K_MAX: u32 = 16383;
/// Least time between two raw reads of a compressed batch's newest frame (`seq::read_raw_again`). A read after every
/// batch cost 7-9 % of the frames at 1 channel, 1 and 100 us/div (verified on the unit, unitlab round 2); between the
/// raw records the UI keeps the measurement of the last one (`compress::hold`), so measurements follow at up to 5 a
/// second.
pub const RAW_PERIOD: std::time::Duration = std::time::Duration::from_millis(200);
/// Deepest record compressed this way. Deeper records keep the deep-memory read of `hw::batch_plan` (a screen window
/// raw, or the whole record compressed to ~625 k points).
pub const MAX_DEPTH: u32 = 1_000_000;
/// Raw bytes a second of recording above which the raw read cannot keep up and a compressed read gains (`gains`). The
/// raw read carried 156 to 181 MB/s on the DHO924S (2026-12-08, compression off, records acquired x frame bytes: 1 ch
/// 5 and 10 us/div, 2 ch 10 us/div); a view below that is bound by its record length, not by its read. Measured on
/// either side (1 ch, records used/s on against off): 50 us/div, 312.5 MB/s, +35 %; 100 us/div, 125 MB/s, -2.3 %;
/// 200 us/div, 62.5 MB/s, -11.5 %. 200 MB/s lies between them, above the read's throughput.
pub const READ_BOUND_BYTES_PER_S: u64 = 200_000_000;
/// Longest raw record (points per channel) whose frames 0 and 1 the batch path checks at the trigger point
/// (`hw::plan::FRAME1_CHECK_MAX`, `read_points`). A longer raw record leaves them out unchecked in a small batch; read
/// as pairs it is short enough for the check (`gains`).
pub const CHECKED_POINTS_MAX: u32 = 100_000;
/// A played crop counts for `gains` when it leaves out at least this part of the record (1 / 8). At Auto depth
/// Extended the crop is the screen and its margins (`crop`), about 67 % of the record (100 k -> 67 k at 1 ch
/// 10 us/div, 100 us/div and 1 ms/div; 78 k with the margins of an eighth of a screen before, whose left-out 22 %
/// raised the records used a second by 27 % at 10 us/div, `gains`). A crop of the screen held at the record's end
/// leaves out less: at 1 ch 100 us/div, Auto depth Extended, a delay of 8 div puts the trigger point at the record's
/// start and the crop holds 83,520 of the 100 k points (16 % left out; 89,062 with the wider margins, 11 %, which
/// played almost the whole record compressed, where the whole record compressed lost, and stayed raw). At Auto depth
/// Screen the screen and its margins hold 66,960 of 70,312 points (5 % left out), and the record stays raw.
pub const CROP_LEFT_OUT_DIV: u32 = 8;
/// Longest record (ns, all its points at its sample rate) whose played crop counts for `gains`. Cropped at k 15 on
/// the DHO924S (2026-12-10, two runs each, records used a second, Display Auto): 1 ch 100 us/div (1.6 ms) 351-352
/// against 321-323 raw, +9 %; 1 ch 200 us/div (3.2 ms) 163/161 against 161/161, +-0; 1 ch 1 ms/div (16 ms) 45-46
/// against 46, +-0, with the pictures that hold a new record down from 96.6 % to 87-88 %. The fewer records a screen
/// step (30.8 ms) holds, the less the smaller payload buys against a compressed batch's costs. 2 ms keeps the one
/// record length that gained and leaves 3.2 ms raw.
pub const CROP_RECORD_MAX_NS: u64 = 2_000_000;

/// Whether the live compression gains for a record of `memsel` points per channel that a raw read carries at
/// `raw_bytes_per_s` (2 bytes a sample of each played channel, `seq::frame_bytes`, times the sample rate), measured in
/// records used per second against `acq.compress = off`:
/// - the record comes in faster than the raw read carries it (`READ_BOUND_BYTES_PER_S`): only then does the smaller
///   payload buy records. Below it the view is bound by its record length, and a compressed batch keeps its costs (not
///   armed ahead, `hw::prearm_keeps_replay`; the raw read of the newest frame every `RAW_PERIOD`): on the DHO924S
///   (2026-12-08) 1 ch 200 us/div acquired 226 records/s with it against 247 without, 100 us/div lost 2.3 %;
/// - or the raw record is too long for the frame checks (`CHECKED_POINTS_MAX`): its pairs are checked, every sample
///   is not, so a small batch keeps frames 0 and 1 at the trigger point (1 ch 1 ms/div 1 M: 29 used of 29 against 19
///   of 37, +53 %, though it acquired fewer);
/// - or the batch plays only a crop of its record (`played` points of each channel's `memsel`, `crop`, played window
///   on), the crop leaves out at least `1 / CROP_LEFT_OUT_DIV` of the record, and the record lasts at most
///   `CROP_RECORD_MAX_NS` (`record_ns`). The FPGA plays every sample of what it reads, pairs or not, and the losses
///   above were of the whole record played: the crop cut 1 ch 10 us/div from 100 k to 78 k samples and raised the
///   records used a second from 973 to 1,236 (DHO924S, 2026-12-09); cropped at k 15, 1 ch 100 us/div rose from 322
///   to 351-352, 1 ms/div gained nothing (2026-12-10, ADR 0116).
pub fn gains(raw_bytes_per_s: u64, memsel: u32, played: u32, record_ns: u64) -> bool {
    let left_out = memsel.saturating_sub(played);
    raw_bytes_per_s > READ_BOUND_BYTES_PER_S
        || memsel > CHECKED_POINTS_MAX
        // an eighth or more, not rounded down: `memsel` need not be a multiple of 8
        || (left_out > 0
            && u64::from(left_out) * u64::from(CROP_LEFT_OUT_DIV) >= u64::from(memsel)
            && record_ns <= CROP_RECORD_MAX_NS)
}

/// Sets `enabled` for the calling thread (tests).
#[cfg(test)]
pub fn force(on: Option<bool>) {
    ON.force(on);
}

/// On unless `acq.compress = off` in system.conf, or OOS_COMPRESS set to empty or 0: on by default since 2026-12-07
/// (docs/fork/compress.md says what ran on which unit). `allowed` still decides for each view.
pub fn enabled() -> bool {
    ON.get()
}

static ON: super::Switch = super::Switch::new(|| !OFF.get());

/// Off: the switch of `enabled` reads `off`.
const OFF: crate::sysconf::Flag = crate::sysconf::Flag { key: "acq.compress", env: Some("OOS_COMPRESS"), on: "off" };

/// On unless `acq.play_window = off` in system.conf, or OOS_PLAY_WINDOW set to empty or 0: a compressed batch plays
/// only the part of its record around the screen and the trigger point (`crop`), not the whole record. On by default
/// since 2026-12-09 (docs/fork/compress.md says what ran on which unit); an old `acq.play_window = on` line still
/// means on.
pub fn play_window_on() -> bool {
    PLAY_WINDOW_ON.get()
}

static PLAY_WINDOW_ON: super::Switch = super::Switch::new(|| !PLAY_WINDOW_OFF.get());

/// Off: the switch of `play_window_on` reads `off`.
const PLAY_WINDOW_OFF: crate::sysconf::Flag =
    crate::sysconf::Flag { key: "acq.play_window", env: Some("OOS_PLAY_WINDOW"), on: "off" };

/// Sets `play_window_on` for the calling thread (tests).
#[cfg(test)]
pub fn force_play_window(on: Option<bool>) {
    PLAY_WINDOW_ON.force(on);
}

/// The crop of a compressed record of `memsel` points with the trigger at point `pre`, a screen of `screen` points
/// centred on point `centre` and factor `k`, as (first point, points): the screen with `crop_margin` pairs' points each
/// side, widened to as many around the trigger point, the first point floored to a multiple of 8 x k
/// (`seq::crop_ok`) and the length rounded up to whole groups of 8 x k samples (the FPGA sends whole groups of 8
/// points, record-play.md 3.4), inside the record. None where the crop would not leave out at least one group of
/// 8 x k samples. Every compressed record is read back to back with the next (no arming ahead), so its samples played
/// set the records a second: margins of an eighth of a screen (at least 4096 samples) played 78,142 of the 100,000
/// samples at 1 ch 10 us/div and none less at 4 ch 10 us/div, where these play about 67 k and 33 k.
pub fn crop(screen: i64, memsel: i64, pre: i64, centre: i64, k: i64) -> Option<(i64, i64)> {
    let k = k.max(1);
    let step = 8 * k;
    let margin = k * crop_margin(screen as f64 / k as f64);
    let lo = (centre - screen / 2 - margin).min(pre - margin).max(0) / step * step;
    let hi = (centre + screen / 2 + margin).max(pre + margin).min(memsel);
    let n = ((hi - lo).max(0) + step - 1) / step * step;
    let n = n.min(memsel - lo);
    (n >= step && n <= memsel - step).then_some((lo, n))
}

/// Points of a compressed frame that `crop` keeps beyond the screen on each side and around the trigger point, for a
/// screen of `screen_points` points: what the drawing of a cropped frame reads beyond its screen. Its software trigger
/// takes the near window alone (`wave::trig_near_only`, `compress::cropped` of the screen's side): `near_span` of the
/// screen's column (`near_col`) each side of the hardware point, read with the smoothing (`compress::smooth_len`, at
/// most 4 columns + 2 points on a map of at least a quarter of `NEAR_COLUMNS`), so the edge it takes, and with it the
/// screen, moves at most that far; and a min/max pair (2 points) for the line into the first and last columns
/// (`compress::deposit_pairs`). At 4,167 points (1 ch 10 us/div, k 15) that is 148 points, 2,220 samples.
pub fn crop_margin(screen_points: f64) -> i64 {
    use oos_dsp::edges::near::{near_col, near_span};
    let col = near_col(screen_points);
    (near_span(col) + 4 * col + 2 + 2) as i64
}

/// A crop played: (first point, points, k).
type Crop = (i64, i64, u32);

/// The crop of the last compressed batch, and the crops `seq::crop_ok` refused since the start (`:SYSTem:STATe?`
/// `play`).
static LAST_CROP: std::sync::Mutex<(Option<Crop>, u64)> = std::sync::Mutex::new((None, 0));

/// Notes the crop of a batch plan: `Some` when played, `None` for one `seq::crop_ok` refused.
pub fn note_crop(c: Option<Crop>) {
    let mut l = LAST_CROP.lock().unwrap_or_else(|e| e.into_inner());
    match c {
        Some(c) => l.0 = Some(c),
        None => l.1 += 1,
    }
}

/// ` play lo L n N k K refused R` for `:SYSTem:STATe?` unless `acq.play_window = off`; empty while it is off.
pub fn play_text() -> String {
    if !play_window_on() {
        return String::new();
    }
    let l = *LAST_CROP.lock().unwrap_or_else(|e| e.into_inner());
    match l.0 {
        Some((lo, n, k)) => format!(" play lo {} n {} k {} refused {}", lo, n, k, l.1),
        None => format!(" play whole refused {}", l.1),
    }
}

/// The live-compression factor of the last batch read: 1 for raw frames (`:SYSTem:STATe?` `compress k`).
static LAST_K: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

pub fn note_batch_k(k: u32) {
    LAST_K.store(k, std::sync::atomic::Ordering::Relaxed);
}

pub fn last_k() -> u32 {
    LAST_K.load(std::sync::atomic::Ordering::Relaxed)
}

/// Live min/max pairs discard sample positions, so time-domain dots need raw frames. Auto draws lines and marks
/// samples only at sparse time bases, where the factor is already 1. The dense fast path also requires plain edge,
/// Normal acquisition, no mask, zones, zoom or Z input, and DC coupling without the 20 MHz limit. Single, segments
/// and LA need their own record reads. The caller handles Roll and scan (`hw::slow_mode`).
pub fn allowed(m: &Model) -> bool {
    !m.dots.yt()
        && m.trig_type == TrigType::Edge
        && m.acq == AcqMode::Normal
        && m.trig_mode != TrigMode::Single
        && m.segments == 0
        && !m.mask_on
        && !m.zoom
        && m.z_src.is_none()
        && !m.zones.iter().any(|z| z.usable())
        && !m.la_on()
        && (0..NCH)
            .all(|c| !m.ch[c].on || (matches!(m.ch[c].coupling, Coupling::Dc | Coupling::Dc50) && m.ch[c].bw != BW_20M))
        && raw_consumers_off(m)
}

/// Nothing reads the record on screen beyond the picture and the measurements (which get raw records, `hold`): no
/// protocol decoder, no math channel or FFT, the scope view without spectrum panes, and a DC trigger
/// path (the software trigger level of AC, LF and HF reject comes from the frame's samples). The UI-only readers
/// (protocol watch, XY) ask for raw frames through `Shared::needs_raw` instead.
pub fn raw_consumers_off(m: &Model) -> bool {
    (0..DECODERS).all(|k| !m.dec_is_on(k))
        && m.math == crate::math::MathOp::Off
        && m.maths.iter().all(|x| x.op == crate::math::MathOp::Off)
        && m.view == AView::Scope
        && !m.spectrum_needs_every_raw()
        && m.trig_coupling() == TrigCoup::Dc
}

/// The smallest factor worth a compressed read of a record whose raw frame is `raw_frame_bytes` long: `K_MIN_LARGE`
/// from `LARGE_FRAME_BYTES`, else `K_MIN`, unless system.conf sets the floors (`Floors`, `acq.compress.k_min`).
pub fn k_min(raw_frame_bytes: usize) -> u32 {
    floors().of(raw_frame_bytes)
}

/// The two floors of `k_min`: for a short raw frame and for a large one (`LARGE_FRAME_BYTES`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Floors {
    pub short: u32,
    pub large: u32,
}

impl Floors {
    /// What the code measured and decided: `K_MIN` and `K_MIN_LARGE`.
    pub const DEFAULT: Floors = Floors { short: K_MIN, large: K_MIN_LARGE };

    /// The floor for a record whose raw frame is `raw_frame_bytes` long.
    pub fn of(&self, raw_frame_bytes: usize) -> u32 {
        if raw_frame_bytes >= LARGE_FRAME_BYTES {
            self.large
        } else {
            self.short
        }
    }
}

/// Smallest factor a setting can ask for: a point stands for at least 2 samples (`k_for` never goes below it).
pub const K_SET_MIN: u32 = 2;

/// The floors in force (`floors_from`), read once. `main` reads them at the start, so a setting that is no whole number
/// is named on stderr there and ignored.
pub fn floors() -> Floors {
    static F: std::sync::OnceLock<Floors> = std::sync::OnceLock::new();
    *F.get_or_init(|| {
        let var = |name: &str| std::env::var(name).ok();
        let (f, bad) = floors_from(
            var("OOS_COMPRESS_K_MIN").as_deref(),
            var("OOS_COMPRESS_K_MIN_LARGE").as_deref(),
            &crate::sysconf::fork_text(),
        );
        for b in bad {
            eprintln!("oos-ui: {}", b);
        }
        f
    })
}

/// The floors for the values of the environment variables OOS_COMPRESS_K_MIN and OOS_COMPRESS_K_MIN_LARGE and the text
/// of system.conf, with a line for each setting left out. Without a setting the floors are `K_MIN` and
/// `K_MIN_LARGE`. `acq.compress.k_min = N` sets both floors to N; `acq.compress.k_min_large = M` then sets the floor of
/// large frames to M. A whole number is held to `K_SET_MIN..=K_MAX`; anything else is left out and named.
pub fn floors_from(env_k_min: Option<&str>, env_k_min_large: Option<&str>, conf: &str) -> (Floors, Vec<String>) {
    let mut bad = Vec::new();
    let mut get = |env: Option<&str>, key: &str| -> Option<u32> {
        let v = crate::sysconf::setting_of(env, conf, key)?.trim();
        if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
            bad.push(format!("{} = {:?} ignored, not a whole number", key, v));
            return None;
        }
        // too many digits for a u64 is far above K_MAX
        Some(v.parse::<u64>().unwrap_or(u64::MAX).clamp(K_SET_MIN as u64, K_MAX as u64) as u32)
    };
    let k_min = get(env_k_min, "acq.compress.k_min");
    let large = get(env_k_min_large, "acq.compress.k_min_large");
    let d = Floors::DEFAULT;
    (Floors { short: k_min.unwrap_or(d.short), large: large.or(k_min).unwrap_or(d.large) }, bad)
}

/// The compression factor for a record of `memsel` points at `rate` samples/s per channel and `tdiv` s/div:
/// `POINTS_PER_COLUMN` points per screen column, 1 (off) below `floor` (`k_min`) or above `MAX_DEPTH`.
pub fn k_for(rate: u64, tdiv: f64, memsel: u32, floor: u32) -> u32 {
    let per_column = rate as f64 * tdiv * HDIV as f64 / SCREEN_COLUMNS;
    let k = (per_column / POINTS_PER_COLUMN).floor().min(K_MAX as f64) as u32;
    if k < floor.max(2) || memsel > MAX_DEPTH {
        1
    } else {
        k
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: the short record of 1 ch 1 us/div left raw (k 3 used 7,957 records/s against 6,706 raw in Display
    // Auto on the DHO924S with the played window), a factor under 12 samples per column, or the measured gain of k 15 lost.
    #[test]
    fn factor_by_time_base() {
        // 1 GSa/s at 10 us/div: 100 samples per column, 4 points per column: k = 25
        assert_eq!(k_for(1_000_000_000, 10e-6, 100_000, K_MIN), 25);
        // 1.25 GSa/s at 5 us/div: 62.5 samples per column: k = 15; at 4 us/div (fine): 50, k = 12
        assert_eq!(k_for(1_250_000_000, 5e-6, 70_312, K_MIN), 15);
        assert_eq!(k_for(1_250_000_000, 4e-6, 70_312, K_MIN), 12);
        // 1.25 GSa/s at 1 us/div: 12.5 samples per column, k 3, the smallest; 2 us/div: k 6, 3.8 us/div: k 11
        assert_eq!(k_for(1_250_000_000, 1e-6, 14_064, K_MIN), K_MIN);
        assert_eq!(k_for(1_250_000_000, 2e-6, 28_128, K_MIN), 6);
        assert_eq!(k_for(1_250_000_000, 3.8e-6, 70_312, K_MIN), 11);
        // under 12 samples per column every sample: 900 ns/div (11.25, k 2), 500 ns/div (6.25)
        assert_eq!(k_for(1_250_000_000, 900e-9, 14_064, K_MIN), 1);
        assert_eq!(k_for(1_250_000_000, 500e-9, 6_256, K_MIN), 1);
        // the old floor of 12 (`acq.compress.k_min = 12`) leaves 1 and 2 us/div raw
        assert_eq!(k_for(1_250_000_000, 1e-6, 14_064, 12), 1);
        assert_eq!(k_for(1_250_000_000, 3.8e-6, 70_312, 12), 1);
        // a large raw frame from k 7: 312.5 MSa/s at 10 us/div, 78 samples per column
        assert_eq!(k_for(312_500_000, 10e-6, 35_156, K_MIN_LARGE), 7);
        assert_eq!(k_for(312_500_000, 5e-6, 35_156, K_MIN_LARGE), 1);
        // never below 2, whatever the floor
        assert_eq!(k_for(1_250_000_000, 1e-6, 14_064, 0), 3);
        assert_eq!(k_for(1_250_000_000, 500e-9, 6_256, 0), 1);
        // deep records keep the deep-memory read
        assert_eq!(k_for(1_250_000_000, 1e-3, 10_000_000, K_MIN), 1);
        assert_eq!(k_for(u64::MAX, 1.0, 1000, K_MIN), K_MAX);
    }

    // Break it catches: a short record (1 ch 1 and 2 us/div, 28 and 56 kB a frame, 142 and 71 a batch read) held to
    // the large floor, a large one held to the short floor (k 3 on a large frame is not measured), or the edge moved.
    #[test]
    fn a_short_and_a_large_raw_frame_have_their_own_floor() {
        assert_eq!(k_min(28_128), K_MIN, "1 ch 1 us/div");
        assert_eq!(k_min(56_256), K_MIN, "1 ch 2 us/div");
        assert_eq!(k_min(LARGE_FRAME_BYTES - 1), K_MIN);
        assert_eq!(k_min(LARGE_FRAME_BYTES), K_MIN_LARGE);
        assert_eq!(k_min(140_624), K_MIN_LARGE, "1 ch 5 us/div");
        const { assert!(4_000_000 / LARGE_FRAME_BYTES <= 32 && K_MIN < K_MIN_LARGE) };
    }

    // Break it catches: a floor key nobody reads, one that moves only one of the two floors, one that is not held to
    // K_SET_MIN..=K_MAX (0 and 1 would only rely on `k_for`, a huge one would wrap in the register), a text that
    // panics or changes the defaults, or the environment variable losing to the file.
    #[test]
    fn the_floors_are_the_measured_ones_unless_system_conf_sets_them() {
        let f = floors_from;
        assert_eq!(f(None, None, ""), (Floors::DEFAULT, vec![]), "no line: K_MIN and K_MIN_LARGE");
        assert_eq!(Floors::DEFAULT, Floors { short: 3, large: 7 });
        assert_eq!(f(None, None, "acq.compress = off\nacq.prearm = off\n").0, Floors::DEFAULT, "other keys");
        // k_min moves both floors
        assert_eq!(f(None, None, "acq.compress.k_min = 2\n"), (Floors { short: 2, large: 2 }, vec![]));
        // k_min_large alone moves the large floor only, and wins over k_min
        assert_eq!(f(None, None, "acq.compress.k_min_large = 5\n").0, Floors { short: 3, large: 5 });
        // the floors of before 2026-12-09
        let old = "acq.compress.k_min = 12\nacq.compress.k_min_large = 7\n";
        assert_eq!(f(None, None, old).0, Floors { short: 12, large: 7 });
        let both = "acq.compress.k_min = 9\nacq.compress.k_min_large = 4\n";
        assert_eq!(f(None, None, both).0, Floors { short: 9, large: 4 });
        // the last line wins; a comment and spaces are no part of the value
        assert_eq!(f(None, None, "acq.compress.k_min = 9\nacq.compress.k_min = 5  # try\n").0.short, 5);
        // settings over image, as for every key
        let over = crate::sysconf::fork_text_of("acq.compress.k_min = 4\n", "acq.compress.k_min = 20\n");
        assert_eq!(f(None, None, &over).0.short, 4);
        // the environment variables over the file
        assert_eq!(f(Some("6"), Some("5"), "acq.compress.k_min = 2\n").0, Floors { short: 6, large: 5 });
        assert_eq!(f(Some("6"), None, "").0, Floors { short: 6, large: 6 });
        // the range: below 2 and above K_MAX are held to it
        assert_eq!(f(None, None, "acq.compress.k_min = 0\n").0.short, K_SET_MIN);
        assert_eq!(f(None, None, "acq.compress.k_min = 1\n").0.large, K_SET_MIN);
        assert_eq!(f(None, None, "acq.compress.k_min = 16383\n").0.short, K_MAX);
        assert_eq!(f(None, None, "acq.compress.k_min = 16384\n").0.short, K_MAX);
        assert_eq!(f(None, None, "acq.compress.k_min = 99999999999999999999999\n").0.short, K_MAX);
        // no whole number (a minus sign, a fraction, hex, a unit, nothing): left out and named once, the other
        // setting still read, no panic
        for text in ["abc", "-3", "2.5", "", "0x10", "12k", "+4"] {
            let conf = format!("acq.compress.k_min = {}\nacq.compress.k_min_large = 4\n", text);
            let (g, bad) = f(None, None, &conf);
            assert!(bad.len() == 1 && bad[0].starts_with("acq.compress.k_min = "), "{text:?}: {bad:?}");
            assert_eq!(g, Floors { short: K_MIN, large: 4 }, "{text:?}");
        }
        assert_eq!(f(Some("x"), None, "").1.len(), 1, "a bad variable is named too");
    }

    // Break it catches: `Floors::of` blind to the frame size (a record of 28 kB or 281 kB read with the other floor),
    // the large-frame edge moved, or `k_min` not reading the floors.
    #[test]
    fn a_floor_is_chosen_by_the_raw_frame_size() {
        let f = Floors { short: 3, large: 5 };
        assert_eq!(f.of(28_128), 3, "1 ch 1 us/div");
        assert_eq!(f.of(LARGE_FRAME_BYTES - 1), 3);
        assert_eq!(f.of(LARGE_FRAME_BYTES), 5);
        // 1 ch 1 us/div at k 3 compresses with the default and stays raw with the old floor of 12
        assert_eq!(k_for(1_250_000_000, 1e-6, 14_064, Floors::DEFAULT.of(28_128)), 3);
        assert_eq!(k_for(1_250_000_000, 1e-6, 14_064, Floors { short: 12, large: 7 }.of(28_128)), 1);
        // 4 ch 5 us/div: a large frame (141 kB) at k 3 stays raw with the default
        assert_eq!(k_for(312_500_000, 5e-6, 17_576, Floors::DEFAULT.of(140_624)), 1);
        // no setting in the test environment: `k_min` answers with the defaults
        assert_eq!(k_min(28_128), K_MIN);
        assert_eq!(k_min(281_000), K_MIN_LARGE);
    }

    // Break it catches: compression where the raw read keeps pace with the recording and the whole record is played
    // (1 ch 100 and 200 us/div, Auto depth: -2.3 and -11.5 % records used/s on the DHO924S), or a lost measured gain
    // (1 ch 5, 10, 50 us/div, 2 ch 10 us/div, 1 ch 1 ms/div at 1 M points).
    #[test]
    fn gains_only_where_the_read_or_the_frame_check_is_the_bound() {
        // raw bytes a second: 2 x channels of the play x sample rate per channel; memsel per channel
        let views = [
            ("1 ch 5 us/div", 2 * 1_250_000_000, 70_312, true),
            ("1 ch 10 us/div", 2 * 625_000_000, 100_000, true),
            ("2 ch 10 us/div", 2 * 2 * 625_000_000, 70_312, true),
            ("1 ch 50 us/div", 2 * 156_250_000, 100_000, true),
            ("1 ch 100 us/div", 2 * 62_500_000, 100_000, false),
            ("1 ch 200 us/div", 2 * 31_250_000, 100_000, false),
            ("1 ch 1 ms/div 100 k", 2 * 6_250_000, 100_000, false),
            ("1 ch 1 ms/div 1 M", 2 * 62_500_000, 1_000_000, true),
        ];
        for (name, bytes, memsel, on) in views {
            // whatever the record lasts: the first two reasons do not ask for it
            assert_eq!(gains(bytes, memsel, memsel, 0), on, "{name}: the whole record played");
            assert_eq!(gains(bytes, memsel, memsel, u64::MAX), on, "{name}: the whole record played");
        }
    }

    // Break it catches: the short slow records of Auto depth Extended left raw although their batch plays a crop of
    // 78 % (1 ch 100 us/div: 351-352 records/s at k 15 against 321-323 raw on the DHO924S), a longer one compressed for
    // its crop (200 us/div, 3.2 ms: +-0; 1 ms/div, 16 ms: no gain, fresh pictures 96.6 % -> 87-88 %), a crop that saves almost nothing
    // counted as a gain (Auto depth Extended at a delay of 8 div, 89 % of the record: nearly the whole record
    // compressed, which lost), or the edges of the share or of the record length moved.
    #[test]
    fn a_played_crop_gains_for_a_short_record_when_it_leaves_out_an_eighth() {
        // raw bytes a second, record length: 100 k points at the view's rate
        // 1 ch 100 us/div
        let (bytes, ns) = (2 * 62_500_000, 1_600_000);
        assert!(!gains(bytes, 100_000, 100_000, ns), "the whole record");
        assert!(gains(bytes, 100_000, 78_125, ns), "the crop of Auto depth Extended");
        assert!(!gains(bytes, 100_000, 89_062, ns), "Auto depth Extended, delay 8 div");
        assert!(gains(bytes, 100_000, 87_022, ns), "Auto depth Extended, delay 7 div (13 % left out)");
        let long = [
            ("1 ch 200 us/div", 2 * 31_250_000, 3_200_000),
            ("1 ch 500 us/div", 2 * 12_500_000, 8_000_000),
            ("1 ch 1 ms/div", 2 * 6_250_000, 16_000_000),
        ];
        for (name, bytes, ns) in long {
            assert!(!gains(bytes, 100_000, 78_125, ns), "{name}: a long record stays raw, cropped or not");
        }
        // the edges: an eighth of the record left out, and the record length (1 ch 100 us/div)
        assert!(gains(bytes, 100_000, 100_000 - 100_000 / CROP_LEFT_OUT_DIV, ns));
        assert!(!gains(bytes, 100_000, 100_000 - 100_000 / CROP_LEFT_OUT_DIV + 1, ns));
        // a record that is no multiple of 8 (and not above CHECKED_POINTS_MAX): 12,499 of 99,999 is less than an
        // eighth (rounded down, 99,999 / 8 is 12,499), 12,500 is not
        assert!(!gains(bytes, 99_999, 99_999 - 12_499, ns), "12,499 of 99,999 left out");
        assert!(gains(bytes, 99_999, 99_999 - 12_500, ns), "12,500 of 99,999 left out");
        assert!(gains(bytes, 100_000, 78_125, CROP_RECORD_MAX_NS));
        assert!(!gains(bytes, 100_000, 78_125, CROP_RECORD_MAX_NS + 1));
        // nothing left out of a tiny record is no gain, and a view that gains already keeps its gain at any length
        assert!(!gains(0, 0, 0, 0) && !gains(0, 7, 7, 0));
        assert!(gains(2 * 625_000_000, 100_000, 100_000, u64::MAX));
        assert!(gains(2 * 62_500_000, 1_000_000, 1_000_000, 16_000_000));
    }

    // Break it catches: compression back to opt-in (no line reads off), or a way back that no longer works
    // (`acq.compress = off` or OOS_COMPRESS=0 still compressing).
    #[test]
    fn on_by_default_off_by_the_key_or_the_variable() {
        OFF.check_both_files();
        let on = |env: Option<&str>, conf: &str| !OFF.of(env, conf);
        assert!(on(None, ""), "no line: on");
        assert!(on(None, "# unit image\nacq.prearm = off\n"), "other keys only: on");
        assert!(!on(None, "acq.compress = off\n"), "acq.compress = off: off");
        assert!(!on(None, "acq.compress = off  # by hand\n"), "with a comment: off");
        assert!(on(None, "acq.compress = on\n"), "an old opt-in line: on");
        assert!(!on(None, "acq.compress = on\nacq.compress = off\n"), "the last line wins");
        assert!(
            !on(None, &crate::sysconf::fork_text_of("acq.compress = off\n", "acq.compress = on\n")),
            "settings over image"
        );
        assert!(!on(Some("0"), "acq.compress = on\n"), "OOS_COMPRESS=0: off");
        assert!(!on(Some(""), ""), "OOS_COMPRESS empty: off");
        assert!(on(Some("1"), "acq.compress = off\n"), "OOS_COMPRESS=1 over the file: on");
    }

    // Break it catches: the crop switch back to opt-in (no line reads off), read from the settings file alone, deaf to
    // OOS_PLAY_WINDOW, or a way back that no longer works (`acq.play_window = off` or OOS_PLAY_WINDOW=0 still cropping).
    #[test]
    fn the_play_window_is_on_by_default_off_by_the_key_or_the_variable() {
        PLAY_WINDOW_OFF.check_both_files();
        let on = |env: Option<&str>, conf: &str| !PLAY_WINDOW_OFF.of(env, conf);
        assert!(on(None, ""), "no line: on");
        assert!(on(None, "# unit image\nacq.compress = off\n"), "other keys only: on");
        assert!(!on(None, "acq.play_window = off\n"), "acq.play_window = off: off");
        assert!(!on(None, "acq.play_window = off  # by hand\n"), "with a comment: off");
        assert!(on(None, "acq.play_window = on\n"), "an old opt-in line: on");
        assert!(!on(None, "acq.play_window = on\nacq.play_window = off\n"), "the last line wins");
        assert!(
            !on(None, &crate::sysconf::fork_text_of("acq.play_window = off\n", "acq.play_window = on\n")),
            "settings over image"
        );
        assert!(
            on(None, &crate::sysconf::fork_text_of("acq.play_window = on\n", "acq.play_window = off\n")),
            "and back"
        );
        assert!(!on(Some("0"), "acq.play_window = on\n"), "OOS_PLAY_WINDOW=0: off");
        assert!(!on(Some(""), ""), "OOS_PLAY_WINDOW empty: off");
        assert!(on(Some("1"), "acq.play_window = off\n"), "OOS_PLAY_WINDOW=1 over the file: on");
    }

    // Break it catches: a crop whose first point is off the 8 x k grid, whose length ends inside a group of 8 points
    // (the FPGA would leave out the last ones), that leaves out the screen, its margins or the trigger point, reaches
    // past the record, or one that saves nothing; margins wider than the trigger search reaches (an eighth of a screen,
    // at least 4096 samples, played 78,142 samples at 1 ch 10 us/div and no crop at 4 ch 10 us/div or 1 ch 5 us/div,
    // where the records a second follow the samples played) or narrower (the screen of a frame whose edge the search
    // found at the end of its near window would run past the crop).
    #[test]
    fn the_crop_holds_the_screen_its_margins_and_the_trigger() {
        // the margin in points: the near window of the screen's column, the smoothing, a pair
        let near = |points: f64| {
            let col = oos_dsp::edges::near::near_col(points);
            (oos_dsp::edges::near::near_span(col) + 4 * col + 4) as i64
        };
        assert_eq!((crop_margin(62_500.0 / 15.0), near(62_500.0 / 15.0)), (148, 148));
        assert_eq!((crop_margin(20_000.0 / 15.0), crop_margin(1.0e6)), (88, 16 * 256 + 64 + 4 * 256 + 4));
        let holds = |(lo, n): (i64, i64), (first, last): (i64, i64), k: i64, memsel: i64| {
            assert!(lo % (8 * k) == 0 && (n % (8 * k) == 0 || lo + n == memsel), "{lo} {n}: the 8 x k grid");
            assert!(lo <= first.max(0) && lo + n >= last.min(memsel) && lo + n <= memsel, "{lo} {n}: {first}..{last}");
        };
        // 1 ch 10 us/div: 100 k points at 625 MSa/s, a screen of 62 500, k 15: 148 points (2,220 samples) each side
        let c = crop(62_500, 100_000, 50_000, 50_000, 15).unwrap();
        assert_eq!(c, (16_440, 67_080));
        holds(c, (50_000 - 31_250 - 2_220, 50_000 + 31_250 + 2_220), 15, 100_000);
        // 4 ch 10 us/div: 35,156 points at 312.5 MSa/s, a screen of 31,250, k 7: 1,036 samples each side
        let c = crop(31_250, 35_156, 17_578, 17_578, 7).unwrap();
        assert_eq!(c, (896, 33_376));
        holds(c, (17_578 - 15_625 - 1_036, 17_578 + 15_625 + 1_036), 7, 35_156);
        // 1 ch 5 us/div: 70,312 points at 1.25 GSa/s, k 15
        let c = crop(62_500, 70_312, 35_156, 35_156, 15).unwrap();
        holds(c, (35_156 - 31_250 - 2_220, 35_156 + 31_250 + 2_220), 15, 70_312);
        assert!(c.1 < 70_312 - 3_000, "{c:?}");
        // a delay: the screen moves, the trigger point and its near window stay inside
        let m = 15 * crop_margin(20_000.0 / 15.0);
        let c = crop(20_000, 100_000, 50_000, 70_000, 15).unwrap();
        holds(c, (50_000 - m, 70_000 + 10_000 + m), 15, 100_000);
        // at the end of the record
        let (lo, n) = crop(20_000, 100_000, 50_000, 95_000, 15).unwrap();
        assert_eq!(lo + n, 100_000);
        // there the length is the record's rest, off the grid: the FPGA sends whole groups of 8 points
        // (`seq::compressed_len`), which end where those of the whole record end, so the crop loses no point of it
        assert_eq!(lo + n / 120 * 120, 100_000 / 120 * 120, "{lo} {n}");
        // the screen fills the record: no crop
        assert_eq!(crop(100_000, 100_000, 50_000, 50_000, 15), None);
        assert_eq!(crop(62_500, 64_000, 32_000, 32_000, 15), None);
    }

    #[test]
    fn the_model_conditions() {
        let mut m = Model::default();
        m.ch[0].on = true;
        // the default view (Dots Auto) is allowed; Dots On never is
        assert!(allowed(&m));
        m.dots = Dots::On;
        assert!(!allowed(&m));
        m.dots = Dots::Auto;
        assert!(allowed(&m));
        m.dots = Dots::Off;
        assert!(allowed(&m));
        for f in [
            |m: &mut Model| m.trig_mode = TrigMode::Single,
            |m: &mut Model| m.acq = AcqMode::Average,
            |m: &mut Model| m.acq = AcqMode::HiRes,
            |m: &mut Model| m.acq = AcqMode::Peak,
            |m: &mut Model| m.zoom = true,
            |m: &mut Model| m.mask_on = true,
            |m: &mut Model| m.segments = 4,
            |m: &mut Model| m.trig_type = TrigType::Pulse,
            |m: &mut Model| m.ch[0].bw = BW_20M,
            |m: &mut Model| m.ch[0].coupling = Coupling::Ac,
        ] {
            let mut x = m.clone();
            f(&mut x);
            assert!(!allowed(&x));
        }
    }

    fn eligible() -> Model {
        let mut m = Model::default();
        m.ch[0].on = true;
        m.dots = Dots::Auto;
        assert!(allowed(&m));
        m
    }

    #[test]
    fn dots_on_keeps_raw_frames_whatever_else_allows_compression() {
        let mut m = eligible();
        m.dots = Dots::On;
        assert!(!allowed(&m));
        // The refusal does not depend on the channel set, the coupling or the other conditions.
        for f in [
            |m: &mut Model| m.ch[1].on = true,
            |m: &mut Model| m.ch[0].coupling = Coupling::Dc50,
            |m: &mut Model| m.ch[0].on = false,
        ] {
            let mut x = m.clone();
            f(&mut x);
            assert!(!allowed(&x));
        }
        // Only the Dots choice decides between the two states.
        for dots in [Dots::Off, Dots::Auto] {
            m.dots = dots;
            assert!(allowed(&m), "{dots:?}");
        }
    }

    #[test]
    fn a_channel_that_is_off_does_not_block_compression() {
        let mut m = eligible();
        m.ch[1].on = false;
        m.ch[1].coupling = Coupling::Ac;
        m.ch[1].bw = BW_20M;
        assert!(allowed(&m));
        m.ch[0].coupling = Coupling::Dc50;
        assert!(allowed(&m));
        m.ch[1].on = true;
        assert!(!allowed(&m));
    }

    #[test]
    fn every_enabled_math_channel_blocks_compression() {
        for selected in 0..crate::math::NMATH {
            let mut m = eligible();
            m.math_select(selected);
            m.math = crate::math::MathOp::Add;
            assert!(!allowed(&m), "selected channel {selected}");

            for channel in 0..crate::math::NMATH {
                if channel != selected {
                    let mut m = eligible();
                    m.math_select(selected);
                    m.maths[channel].op = crate::math::MathOp::Add;
                    assert!(!allowed(&m), "selected {selected}, enabled {channel}");
                }
            }
        }
    }

    #[test]
    fn a_second_reader_of_the_record_blocks_compression() {
        for f in [
            |m: &mut Model| m.trig_coup = TrigCoup::Ac,
            |m: &mut Model| m.trig_coup = TrigCoup::LfReject,
            |m: &mut Model| m.trig_coup = TrigCoup::HfReject,
            |m: &mut Model| m.z_src = Some(0),
            |m: &mut Model| m.math = crate::math::MathOp::Add,
            |m: &mut Model| m.view = AView::Spectrum,
        ] {
            let mut x = eligible();
            f(&mut x);
            assert!(!allowed(&x));
        }
    }
}
