// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The hardware settings for the UI model (`settings`): roll and scan switching, Auto depth and its record
//! (`Model::auto_depth`), live compression,
//! averaging, hardware segments and the UI trigger as a TPU trigger. A new field of `Settings` that follows the
//! model is filled here.

use super::decode::bw_code;
use super::plan::batch_plan;
use super::serial::{hw_serial, serial_lines_acquired};
use super::units::header_probe;
use crate::board::Slow;
use crate::model::*;
use oos_hal::dho::seq::{self, Chan, Couple, Segments, Settings, Trig};
use oos_hal::dho::{auxout, hz, roll, tpu, uarttrig};

/// Time base from which the hardware source streams in roll mode: 200 ms/div (stock: 50 ms/div). Below it the stream
/// comes out too fast for its time axis with two or four channels, a normal acquisition is right there.
pub const ROLL_TDIV: f64 = 0.2;
/// Time base from which the hardware source sweeps in scan mode when Auto Roll is off (stock: 200 ms/div).
pub const SCAN_TDIV: f64 = 0.2;

/// The stock switching rule: Auto Roll on -> roll from 50 ms/div; off -> scan from 200 ms/div unless averaging.
pub fn slow_mode(m: &Model) -> Slow {
    // f32 time bases: 5 ms is 4.99999989 ms
    let tdiv = m.hw_time_per_div() as f64 * 1.0001;
    if m.auto_roll && tdiv >= ROLL_TDIV {
        Slow::Roll
    } else if !m.auto_roll && tdiv >= SCAN_TDIV && m.acq != AcqMode::Average {
        Slow::Scan { delay: m.delay as f64, single: m.trig_mode == TrigMode::Single }
    } else {
        Slow::Off
    }
}

/// SINGLE ends with the first frame after the press (`Settings::single`): one frame per batch and no batch after it
/// until the next press. Not when the UI may refuse that frame and wait for another: a protocol trigger (the decoder
/// decides) or a zone trigger.
fn single_takes_first(m: &Model) -> bool {
    m.trig_mode == TrigMode::Single && m.trig_type != TrigType::Bus && !m.zones.iter().any(|z| z.usable())
}

/// Whether the thread acquires another batch for SINGLE: not once a batch brought frames under this press's `stamp`
/// (`done`). The UI's STOP reached the thread only a few UI steps later, and each batch in between counted:
/// `acquired` +10 at 1 us/div, +3 at 1 ms/div per press (unit 2026-11-13).
pub(super) fn single_wants_more(b: &Settings, done: Option<u64>, stamp: u64) -> bool {
    !b.single || done != Some(stamp)
}

/// Live record length for Auto depth (keeps the read short enough for a fluid display).
pub(super) const LIVE_DEPTH: i128 = 100_000;

/// Auto depth at short time bases: the stock record is exactly one screen at the full rate, so after the software
/// trigger moves the record by a few samples the edge of the screen has no data (acquisition-start.md, C2H read rules
/// 3). An eighth more memory (at least 64 points, a multiple of 8) at the same rate: `hz::prep` keeps the full rate for
/// a depth above one screen and centres the record on the trigger.
pub(super) fn screen_margin(memsel: i128) -> i128 {
    (memsel + (memsel / 8).max(64) + 7) / 8 * 8
}

/// Auto depth with a trigger delay: the record is centred on the delayed screen, but the trigger has to stay inside it
/// (`seq::State::configure` clamps the delay to half a record, trigger.md 4). A delay beyond half of the `base` record
/// then showed only the part of the screen up to the record's end (10 us/div, 200 us delay: 20 us of 100, unit
/// 2026-11-13). The record then gets the depth that reaches from the trigger (a division inside) past the delay at the
/// full rate; the depth limit of the channels still applies afterwards.
fn delay_depth(mask: u32, tdiv: f64, delay: f64, base: i128) -> i128 {
    let p = hz::prep(mask, oos_hal::dho::seq::tdiv_fs(tdiv), base, 0);
    let span = p.memsel as f64 / p.rate.max(1) as f64;
    if !delay.is_finite() || 2.0 * delay.abs() <= span {
        return base;
    }
    let full = (oos_hal::dho::clock::NOMINAL_HZ / hz::ratio(mask) as i128) as f64;
    // at most the deepest record of the board; `settings` then limits it to the channels' memory
    let want = ((2.0 * delay.abs() + 2.0 * tdiv) * full).ceil().min(125e6) as i128;
    ((want + 7) / 8 * 8).max(base)
}

/// Points a span of `span_fs` holds at `rate`, rounded up.
fn points_in(span_fs: i128, rate: u64) -> i128 {
    (span_fs * rate as i128 + hz::FS - 1) / hz::FS
}

/// Auto memory Screen (ADR 0104): the Auto record `s` (Extended) shortened to the screen and its margin of
/// `screen_margin`, at the rate Extended takes (`Settings::sample_rate`, `hz::at_rate`: by `hz::prep`'s rule the
/// shorter record would ask for another rate, mostly one no divider makes). A trigger delay lengthens it to reach from
/// a division beyond the trigger to the delayed screen, as `delay_depth` does. `s` stays as it is where the record
/// would not be shorter, or the dividers or the segment do not allow it.
fn screen_record(s: &mut Settings) {
    let Ok(extended) = seq::record_geometry(s) else { return };
    let tdiv_fs = seq::tdiv_fs(s.tdiv);
    let delay = seq::time_fs(s.delay).abs();
    let screen = screen_margin(points_in(10 * tdiv_fs, extended.rate));
    // the record is centred on the delayed screen: the trigger needs half a record beyond the delay
    let points = if 2 * (delay + extended.dot_fs as i128) > screen * extended.dot_fs as i128 {
        ((points_in(2 * (delay + tdiv_fs), extended.rate) + 7) / 8 * 8).max(screen)
    } else {
        screen
    };
    if points >= extended.memsel as i128 {
        return;
    }
    let shorter = hz::at_rate(s.mask, extended.rate, points, seq::time_fs(s.delay));
    if shorter.is_some_and(|p| p.rate == extended.rate && p.pre > 0 && p.post > 0) {
        s.depth = points;
        s.sample_rate = std::num::NonZeroU64::new(extended.rate);
    }
}

/// The centred record of `s` as `seq::State::configure` makes it, before LA and hardware average. It cannot fail:
/// without `Settings::sample_rate` it is `hz::prep`'s record, and `screen_record` sets a rate only for a record
/// `hz::at_rate` accepted. A fallback here would hide a record `configure` refuses.
fn record(s: &Settings) -> hz::Params {
    seq::record_geometry(s).expect("screen_record sets a sample rate only for a record hz::at_rate accepts")
}

/// The hardware settings for the UI model.
pub fn settings(m: &Model, program_afe: bool) -> Settings {
    let mut mask = (0..NCH).filter(|&c| m.ch[c].on).fold(0u32, |a, c| a | 1 << c);
    // a trigger source is acquired whether it is shown or not (trigger.md 2.1, 2.4)
    mask |= m.trig_channels().iter().enumerate().filter(|(_, &u)| u).fold(0u32, |a, (c, _)| a | 1 << c);
    if mask == 0 {
        // nothing shown: with the LA on the trigger source is acquired hidden (la.md 0.5), else CH1
        mask = if m.la_on() { 1 << m.trig_src.min(NCH - 1) } else { 1 };
    }
    let tdiv = m.hw_time_per_div() as f64;
    let depth = match mdepths()[m.mdepth].1 {
        // roll streams without reading the memory: the stock Auto depth gives the stock point spacing (10 us at
        // 100 ms/div)
        0 if slow_mode(m) != Slow::Off => 0,
        0 => {
            let auto = hz::prep(mask, oos_hal::dho::seq::tdiv_fs(tdiv), 0, 0);
            let base = if auto.memsel as i128 > LIVE_DEPTH { LIVE_DEPTH } else { screen_margin(auto.memsel as i128) };
            delay_depth(mask, tdiv, m.delay as f64, base)
        }
        // roll and scan: a fixed depth below 1 M becomes 1 M (roll-mode.md 1.3)
        d if slow_mode(m) != Slow::Off => (d as i128).max(1_000_000),
        d => d as i128,
    };
    // logic analyser: the record holds analog and LA, so the depth stays within the LA limits
    let la = m.la_on().then(|| oos_hal::dho::la::Set {
        thr: [m.la.thr(0) as f64, m.la.thr(1) as f64],
        analog_shown: m.n_on() > 0,
        // the thread puts in the zero codes of the unit's cal_la.hex
        cal: oos_hal::dho::la::Cal::default(),
        roll: slow_mode(m) != Slow::Off,
    });
    // the depth of the menu may be from fewer channels: never beyond the limit of the channels on now
    // and of the mode (Average: `AVG_MAX_DEPTH`)
    let max_mem = oos_hal::model::platform().limits.mem(mask.count_ones() as usize, m.la_on()).min(m.mode_max_mem());
    let depth = if depth > 0 { depth.min(max_mem as i128) } else { depth };
    // roll faster than 50 ms/div: no more than the roll stream's rate
    let df = roll::depth_for(oos_hal::dho::seq::tdiv_fs(tdiv));
    let depth = if slow_mode(m) == Slow::Roll && df > 0 {
        if depth == 0 {
            df
        } else {
            depth.min(df)
        }
    } else {
        depth
    };
    let ch = std::array::from_fn(|c| Chan {
        scale: m.ch[c].volts_per_div() as f64,
        offset: m.ch[c].offset as f64,
        bw: bw_code(m.ch[c].bw),
        probe: m.ch[c].probe as f64,
        bias: m.ch[c].bias as f64,
        skew: m.ch[c].skew as f64,
        couple: match m.ch[c].coupling {
            // a board without it never gets it (`Model::fit_platform`)
            Coupling::Dc | Coupling::Dc50 => Couple::Dc,
            Coupling::Ac => Couple::Ac,
            Coupling::Gnd => Couple::Gnd,
        },
        invert: m.ch[c].invert,
    });
    // protocol trigger: hardware edge on the line where frames start (the protocol's start role: SPI chip select, I2S
    // word select, else the data line)
    let mut src = if m.trig_type == TrigType::Bus {
        [Some(m.dec_src), Some(m.dec_src2), m.dec_cs, m.dec_src4][m.dec_proto.start_role().min(3)].unwrap_or(m.dec_src)
    } else {
        m.trig_src
    };
    if mask & (1 << src) == 0 {
        src = mask.trailing_zeros() as usize;
    }
    let mut s = Settings {
        // roll and scan have their own way with the position
        delay: if slow_mode(m) == Slow::Off { m.delay as f64 } else { 0.0 },
        mode: if m.acq == AcqMode::Peak { oos_hal::dho::acq::Mode::Peak } else { oos_hal::dho::acq::Mode::Normal },
        holdoff: (m.holdoff as f64).max(oos_hal::dho::seq::HOLDOFF_MIN),
        mask,
        tdiv,
        depth,
        sample_rate: None,
        ch,
        afe: program_afe,
        // LA line n: the stock source number 9 + n (trigger.md 2.2)
        trig_src: m.trig_line().or(bus_line(m)).map_or(src as u32 + 1, |n| 9 + n as u32),
        slope: match (m.trig_type, m.slope) {
            // frames start with a falling edge (start bit, SOF, break, I2C start, CS); I2S and the modules that say so
            // (1553, ARINC 429): either edge
            (TrigType::Bus, _) => match m.dec_proto.start_edge() {
                Slope::Rise => tpu::Slope::Rising,
                Slope::Either => tpu::Slope::Either,
                Slope::Fall => tpu::Slope::Falling,
            },
            (_, Slope::Rise) => tpu::Slope::Rising,
            (_, Slope::Fall) => tpu::Slope::Falling,
            (_, Slope::Either) => tpu::Slope::Either,
        },
        // two-level types: the upper level; all others: the level itself
        level: match m.trig_type {
            TrigType::Slope | TrigType::Runt | TrigType::Window => m.trig_level.max(m.trig_level2),
            TrigType::Bus => m.dec_thr,
            _ => m.trig_level,
        } as f64,
        auto: m.trig_mode == TrigMode::Auto,
        auto_fast: m.auto_fast && m.trig_mode == TrigMode::Auto,
        single: single_takes_first(m),
        play4: true,
        blocks: 7,
        header: header_probe(),
        noise_reject: m.trig_nrej,
        trig_couple: match m.trig_coupling() {
            TrigCoup::Dc => tpu::Coupling::Dc,
            TrigCoup::Ac => tpu::Coupling::Ac,
            TrigCoup::LfReject => tpu::Coupling::LfReject,
            TrigCoup::HfReject => tpu::Coupling::HfReject,
        },
        frames: 1,
        lead_unread: false,
        compress: 1,
        trigger: hw_trigger(m),
        window: None,
        la,
        segments: (m.seg_hw && m.segments > 0 && hw_segments_ok(m))
            .then_some(Segments { n: m.segments as u32, interval: m.seg_ivl as f64 }),
        aux: aux_out(m.aux_out),
        // the mask test and zone trigger come from the UI (`Shared::mask_want`, `zone_want`), merged in the acquisition
        // thread (`hw_merge`)
        hwmask: None,
        hwzone: None,
    };
    // the hardware UART fires inside the frame, the software trigger point is the end of its stop bit: the record is
    // centred on the software point (docs/fork/hwuart.md)
    if let (Trig::Uart(u), Slow::Off) = (&s.trigger, slow_mode(m)) {
        s.delay += uarttrig::sw_offset_s(u);
    }
    // the SPI and I2C receivers need every line they use among the acquired channels; else the edge trigger
    if !serial_lines_acquired(&s.trigger, s.mask) {
        s.trigger = Trig::Edge;
    }
    if mdepths()[m.mdepth].1 == 0 && m.auto_depth == AutoDepth::Screen && slow_mode(m) == Slow::Off && s.la.is_none() {
        screen_record(&mut s);
    }
    if let Some(count) = hw_avg_count(m, &s) {
        s.mode = oos_hal::dho::acq::Mode::Average { count };
    }
    if crate::board::policy::compress::enabled() {
        live_compress(m, &mut s);
    }
    s
}

/// The live compression for the model (compress.rs): the factor of `policy::compress::k_for` for the record of `s` where the
/// model allows it (not in roll or scan), else none. The factor is for the time/div on screen: with the fine time base
/// the record is that of the step above (`s.tdiv`), the screen shows less of it, and a factor for the step left fewer
/// points per column than the pairs path of the drawing needs (`drawpipe::draw_frame`). Only where it gains
/// (`policy::compress::gains`): a raw read slower than the recording, a raw record too long for the frame checks, or a
/// short record whose batch plays only a crop that leaves out a real part of it (`play_window`, the played window on).
pub(super) fn live_compress(m: &Model, s: &mut Settings) {
    use crate::board::policy::compress;
    if slow_mode(m) != Slow::Off
        || !compress::allowed(m)
        || s.la.is_some()
        || s.segments.is_some()
        || !matches!(s.mode, oos_hal::dho::acq::Mode::Normal)
    {
        return;
    }
    // the record as `configure` places it: the delay moves its trigger point, and with it the crop (`play_window`)
    let p = seq::placed_geometry(s).unwrap_or_else(|_| record(s));
    // the raw frame's bytes, whatever factor `s` holds already
    let floor = compress::k_min(seq::frame_bytes(&seq::raw_settings(s), &p));
    let k = compress::k_for(p.rate, m.time_per_div() as f64, p.memsel, floor);
    // the points of each channel a batch at that factor plays: its crop (`play_window`), else the whole record
    let played = match live_crop(&Settings { compress: k, ..s.clone() }, &p) {
        Some(((_, n, _), true)) => n as u32,
        _ => p.memsel,
    };
    // how long the record lasts (`plan::record_ns`, built for the unit and the tests only)
    let record_ns = (f64::from(p.memsel) * 1e9 / p.rate.max(1) as f64) as u64;
    // the raw read's bytes per sample of each played channel (`seq::frame_bytes`: 2 x ratio a sample time)
    if compress::gains(2 * u64::from(p.ratio) * p.rate, p.memsel, played, record_ns) {
        s.compress = k;
    }
}

/// A reader of every frame in the UI that the model does not show (protocol watch, XY: `Shared::needs_raw`) switches
/// the live compression off.
pub(super) fn raw_for_ui(s: &mut Settings, needs_raw: bool) {
    if needs_raw {
        s.compress = 1;
    }
}

/// The batch was read with the live compression (`live_compress`): its newest frame is read again raw
/// (`seq::read_raw_again`) for the record the UI keeps.
pub(super) fn raw_newest(b: &Settings, p: &hz::Params) -> bool {
    b.compress > 1 && p.memsel <= crate::board::policy::compress::MAX_DEPTH
}

/// The crop of a batch of the live compression (`raw_newest`) unless `acq.play_window = off`: the window of
/// `policy::compress::crop` for the screen of `b.tdiv` (the record's step; a fine time base shows less of it) around
/// the trigger point moved by `b.delay`, when `seq::crop_ok` plays it. None with the switch off, for a batch that is
/// not compressed, already has a window (a deep record), is Single, or whose crop would save nothing; a refused crop is
/// counted (`:SYSTem:STATe?`) and the whole record is read. STOP, the raw read again and the views after a STOP read
/// the whole record (`seq::raw_settings`, `stop_plan`).
pub(super) fn play_window(b: &Settings, p: &hz::Params) -> Option<(u32, i64)> {
    let ((lo, n, k), ok) = live_crop(b, p)?;
    crate::board::policy::compress::note_crop(ok.then_some((lo, n, k)));
    ok.then_some((n as u32, lo - p.pre as i64))
}

/// The crop `play_window` asks for batch `b`, as (first point, points, k), and whether `seq::crop_ok` plays it; nothing
/// counted. `live_compress` asks it with the factor it would set.
fn live_crop(b: &Settings, p: &hz::Params) -> Option<((i64, i64, u32), bool)> {
    use crate::board::policy::{compress, deep};
    if !compress::play_window_on() || !raw_newest(b, p) || b.window.is_some() || b.single || p.rate == 0 {
        return None;
    }
    let k = seq::compress_k(b, p);
    let centre = p.pre as i64 + (b.delay * p.rate as f64).round() as i64;
    let screen = deep::screen(b.tdiv, p.rate as f64);
    let (lo, n) = compress::crop(screen, p.memsel as i64, p.pre as i64, centre, k as i64)?;
    let ok = seq::crop_ok(&Settings { window: Some((n as u32, lo - p.pre as i64)), ..b.clone() }, p).is_ok();
    Some(((lo, n, k), ok))
}

/// The AUX OUT set-up of the menu choice. Pass/fail takes the default pulse of `auxout::PassFail` (docs/fork/auxout.md).
pub(super) fn aux_out(a: AuxOut) -> auxout::AuxOut {
    match a {
        AuxOut::TrigOut => auxout::AuxOut::TriggerOut,
        AuxOut::Off => auxout::AuxOut::Off,
        AuxOut::PassFail => auxout::AuxOut::PassFail(auxout::PassFail::DEFAULT),
    }
}

/// The count of a hardware average for the model and its settings `s`, None for the software average
///: Average mode with `Model::avg_hw`, a power-of-two count, ordinary triggered
/// records (not roll or scan, which average in software as in stock), no LA, no hardware segments (they record raw
/// frames), and a record whose average segment fits the frame ring.
fn hw_avg_count(m: &Model, s: &Settings) -> Option<u32> {
    if m.acq != AcqMode::Average || !m.avg_hw || slow_mode(m) != Slow::Off || s.la.is_some() || s.segments.is_some() {
        return None;
    }
    let p = hz::avg_params(record(s));
    oos_hal::dho::avg::hw_count(m.avg_count).filter(|_| p.max_frames > 0)
}

/// The model's set-up averages in the FPGA (`Board::avg_hw`).
pub fn avg_hw_ok(m: &Model) -> bool {
    matches!(settings(m, false).mode, oos_hal::dho::acq::Mode::Average { .. })
}

/// How the FPGA average is read: running (default), or with OOS_HWAVG=hold a cumulative average of the
/// count that is shown when complete and then cleared. A hardware test on the unit decides which one is right.
pub(super) fn avg_kind() -> oos_hal::dho::avg::Kind {
    static K: std::sync::OnceLock<oos_hal::dho::avg::Kind> = std::sync::OnceLock::new();
    *K.get_or_init(|| {
        if std::env::var("OOS_HWAVG").is_ok_and(|v| v == "hold") {
            oos_hal::dho::avg::Kind::Hold
        } else {
            oos_hal::dho::avg::Kind::Running
        }
    })
}

/// Hardware segments record ordinary triggered frames: not in roll or scan, not with the LA (its record layout and
/// read are not worked out for them).
fn hw_segments_ok(m: &Model) -> bool {
    slow_mode(m) == Slow::Off && !m.la_on()
}

/// Most hardware segments for the model's set-up (`Board::seg_max`): the whole-memory limit of its segment size.
/// None where no segment of that size fits (100 M and 125 M points): the software history records them.
pub fn seg_max(m: &Model) -> Option<usize> {
    if !hw_segments_ok(m) {
        return None;
    }
    let p = record(&settings(m, false));
    Some(hz::max_record_frames(p.seg) as usize).filter(|&n| n > 0)
}

/// Settings for reading hardware segments back: the live batch plan (compression above 1 M points) with the header
/// on, at most ~4 MB and half the UI queue per read.
pub fn seg_read_plan(s: &Settings, p: &hz::Params) -> Settings {
    let b = batch_plan(s, p);
    let fb = oos_hal::dho::seq::frame_bytes(&oos_hal::dho::seg::read_settings(&b, 1), p).max(1);
    let k = ((4_000_000 / fb) as u32).clamp(1, (crate::board::QUEUE_MAX / 2) as u32);
    oos_hal::dho::seg::read_settings(&b, k)
}

/// Time of the first LA word of a roll frame relative to frame point `pre`, so that the newest word (index `n_la` - 1,
/// spacing `la_dt`) sits at the time of the newest analog point (index `len` - 1, spacing `dt`).
pub fn roll_la_t0(len: usize, pre: usize, dt: f64, n_la: usize, la_dt: f64) -> f64 {
    (len as f64 - 1.0 - pre as f64) * dt - (n_la as f64 - 1.0).max(0.0) * la_dt
}

/// Protocol trigger on LA lines: the line where frames start (as for the channels: SPI / I2S chip select, else data).
fn bus_line(m: &Model) -> Option<u8> {
    if !m.bus_on_la() {
        return None;
    }
    m.dec_la[m.dec_proto.start_role().min(3)].or(m.dec_la[0])
}

/// The UI trigger as a hardware (TPU) trigger. Two-level types: `Settings::level` is the upper level.
fn hw_trigger(m: &Model) -> Trig {
    use tpu::{Edge, Pat, Polarity, VideoStd as HStd, VideoSync as HSync, When, WindowEvent};
    let (t1, t2) = (m.trig_t1 as f64, m.trig_t2 as f64);
    let (when, lower, upper) = match m.trig_when {
        WhenKind::Off => (When::None, 0.0, 0.0),
        WhenKind::Gt => (When::Gt, t1, 0.0),
        WhenKind::Lt => (When::Lt, 0.0, t1),
        WhenKind::In => (When::In, t1.min(t2), t1.max(t2)),
        WhenKind::Out => (When::Out, t1.min(t2), t1.max(t2)),
    };
    let pol = if m.trig_pol == Pol::Pos { Polarity::Pos } else { Polarity::Neg };
    let lo = m.trig_level.min(m.trig_level2) as f64;
    // Duration has no edges: what is left from Pattern counts as don't care, as in the software trigger
    let pats = m.pat.map(|b| match b {
        Bit::H => Pat::H,
        Bit::L => Pat::L,
        Bit::X => Pat::X,
        Bit::R | Bit::F if m.trig_type == TrigType::Duration => Pat::X,
        Bit::R => Pat::Rise,
        Bit::F => Pat::Fall,
    });
    let levels = m.pat_levels.map(|v| v as f64);
    // D lines: H / L / X (an edge is only offered on the channels)
    let la = if m.la_on() {
        m.pat_la.map(|b| match b {
            Bit::H => Pat::H,
            Bit::L => Pat::L,
            _ => Pat::X,
        })
    } else {
        [Pat::X; 16]
    };
    let edge2 = if m.trig_slope2 == Slope::Fall { Edge::Falling } else { Edge::Rising };
    match m.trig_type {
        TrigType::Edge => Trig::Edge,
        TrigType::Pulse => Trig::Pulse { pol, when, lower, upper },
        TrigType::Slope => Trig::Slope { when, lower, upper, lo },
        TrigType::Runt => Trig::Runt { pol, when, lower, upper, lo },
        TrigType::Window => Trig::Window {
            event: match m.win_mode {
                WinMode::Enter => WindowEvent::Enter,
                WinMode::Exit => WindowEvent::Exit,
                WinMode::Inside => WindowEvent::Time,
            },
            time: t1,
            lo,
        },
        TrigType::Timeout => Trig::Timeout { time: t1 },
        TrigType::Delay => {
            Trig::Delay { srcb: m.trig_src2 as u32 + 1, eb: edge2, when, lower, upper, levelb: m.trig_level2 as f64 }
        }
        TrigType::Pattern => Trig::Pattern { pats, la, levels },
        TrigType::Duration => Trig::Duration { pats, la, when, lower, upper, levels },
        TrigType::SetupHold => Trig::SetupHold {
            clk: m.trig_src2 as u32 + 1,
            clk_edge: edge2,
            setup: m.setup as f64,
            hold: m.hold as f64,
            levelc: m.trig_level2 as f64,
        },
        TrigType::NthEdge => Trig::Nth { count: m.nth_n, idle: m.nth_idle as f64 },
        // protocol trigger: the TPU's UART, SPI or I2C receiver where it can (`trig.serial_hw = on`, `hw_serial`); else the TPU fires
        // on edges of the decoder's line (see `settings`) and the software picks the matching frame out of the record
        TrigType::Bus => hw_serial(m).unwrap_or(Trig::Edge),
        TrigType::Video => Trig::Video {
            std: if m.video_std == VideoStd::Pal { HStd::Pal } else { HStd::Ntsc },
            // the TPU has no "all fields": odd field triggers once per frame [A]
            sync: match m.video_sync {
                VSync::AllLines => HSync::AnyLine,
                VSync::Line => HSync::Line,
                VSync::Odd | VSync::AllFields => HSync::OddField,
                VSync::Even => HSync::EvenField,
            },
            line: m.video_line,
        },
    }
}

#[cfg(test)]
mod auto_memory_tests {
    use super::*;

    /// The model at `tdiv` with channel mask `mask`, Auto depth and the record of `policy`.
    fn model(mask: u32, tdiv: f32, policy: AutoDepth) -> Model {
        let mut m = Model {
            tscale: tscales().iter().position(|&t| (t - tdiv).abs() < tdiv * 1e-3).unwrap(),
            trig_src: mask.trailing_zeros() as usize,
            auto_depth: policy,
            ..Default::default()
        };
        for c in 0..NCH {
            m.ch[c].on = mask & (1 << c) != 0;
        }
        m
    }

    /// The record `seq::State::configure` makes for the model: (rate, points, pre, post).
    fn configured(m: &Model) -> (u64, u32, u32, u32) {
        let s = settings(m, false);
        let (_, p) = seq::State::handover(s.mask, None).configure(&s, None, None).unwrap();
        (p.rate, p.memsel, p.pre, p.post)
    }

    // Break it catches: Screen that takes the rate `hz::prep` asks for the shorter record (14.06 MSa/s at 500 us/div,
    // which no divider makes), a record of other than the screen and an eighth, Screen that changes Extended's rate,
    // and Extended that is no longer the Auto record of before.
    #[test]
    fn screen_keeps_the_extended_rate_with_a_shorter_record() {
        for (mask, tdiv, rate, extended, screen) in [
            (1, 1e-6f32, 1_250_000_000, 14_064, 14_064),
            (3, 1e-6, 625_000_000, 7_032, 7_032),
            (1, 10e-6, 625_000_000, 100_000, 70_312),
            (3, 10e-6, 625_000_000, 70_312, 70_312),
            (1, 500e-6, 12_500_000, 100_000, 70_312),
            (15, 100e-6, 62_500_000, 100_000, 70_312),
            (1, 10e-3, 500_000, 100_000, 56_256),
        ] {
            let at = |policy| configured(&model(mask, tdiv, policy));
            let half = |n: u32| (n / 2, n - n / 2);
            assert_eq!(
                at(AutoDepth::Extended),
                (rate, extended, half(extended).0, half(extended).1),
                "{tdiv} {mask:#x}"
            );
            assert_eq!(at(AutoDepth::Screen), (rate, screen, half(screen).0, half(screen).1), "{tdiv} {mask:#x}");
            let s = settings(&model(mask, tdiv, AutoDepth::Screen), false);
            assert_eq!(s.sample_rate.is_some(), screen < extended, "{tdiv} {mask:#x}");
            if screen < extended {
                assert_ne!(hz::prep(mask, seq::tdiv_fs(tdiv as f64), screen as i128, 0).rate, rate);
            }
        }
    }

    // Break it catches: a time base or channel set where Screen takes another rate than Extended or a longer record,
    // or where its record fails the configuration.
    #[test]
    fn screen_is_never_longer_and_never_at_another_rate() {
        let mut shorter = 0;
        for tdiv in tscales().iter().copied().filter(|&t| (t as f64) < ROLL_TDIV / 1.001) {
            for mask in [1, 2, 3, 7, 15] {
                let extended = configured(&model(mask, tdiv, AutoDepth::Extended));
                let screen = configured(&model(mask, tdiv, AutoDepth::Screen));
                assert_eq!(screen.0, extended.0, "{tdiv} s/div {mask:#x}");
                assert!(screen.1 <= extended.1, "{tdiv} s/div {mask:#x}");
                shorter += usize::from(screen.1 < extended.1);
            }
        }
        assert!(shorter > 20, "{shorter}");
    }

    // Break it catches: Screen applied to a fixed depth, with the LA on (whose rate rule comes after) or in roll.
    #[test]
    fn screen_leaves_fixed_depths_the_la_and_roll_alone() {
        let same = |f: &dyn Fn(&mut Model)| {
            let (mut a, mut b) = (model(1, 500e-6, AutoDepth::Extended), model(1, 500e-6, AutoDepth::Screen));
            f(&mut a);
            f(&mut b);
            assert_eq!(settings(&a, false), settings(&b, false));
        };
        same(&|m| m.mdepth = mdepths().iter().position(|d| d.1 == 100_000).unwrap());
        same(&|m| m.la.on = true);
        same(&|m| m.tscale = tscales().iter().position(|&t| t as f64 >= ROLL_TDIV).unwrap());
    }

    // Break it catches: a Screen record centred on a delayed screen that loses the trigger or the screen's edge.
    #[test]
    fn screen_with_a_delay_keeps_the_trigger_and_the_screen() {
        for (delay, shorter) in [(-200e-6f32, false), (-60e-6, true), (0.0, true), (60e-6, true), (200e-6, false)] {
            let mut m = model(1, 10e-6, AutoDepth::Extended);
            m.delay = delay;
            let extended = configured(&m);
            m.auto_depth = AutoDepth::Screen;
            let (rate, points, pre, post) = configured(&m);
            assert_eq!(rate, extended.0);
            assert_eq!(points < extended.1, shorter, "delay {delay}");
            assert!(pre > 0 && post > 0, "delay {delay}");
            let dot = 1.0 / rate as f64;
            let (first, last) = (-(pre as f64) * dot, post as f64 * dot);
            let (lo, hi) = (delay as f64 - 50e-6, delay as f64 + 50e-6);
            assert!(first <= lo + dot && last >= hi - dot, "delay {delay}: {first}..{last}");
        }
    }
}
