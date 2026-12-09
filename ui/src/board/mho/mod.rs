// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900 behind `Board` (docs/mho.md, a preview, ADR 0082). Its acquisition thread (`hw`) runs only when
//! `oos-mho-live` started the board from the unit's own recordings of the stock system and oos-ui with `--hw`; it sets
//! the board from the screen's keys and drives the counter and both generators (`units`). Without the recordings the
//! screen shows the demo signal (`Platform::drives_hardware` is false for this build). Of the front panel it reads the
//! keys and sets the LEDs. Here are the UI's terms of the board: channels, scales, couplings, depths, generators, and
//! the SoC's temperatures.

#[cfg(target_os = "linux")]
mod hw;
#[cfg(target_os = "linux")]
mod live;
#[cfg(target_os = "linux")]
mod poke;
#[cfg(target_os = "linux")]
mod roll;
#[cfg(target_os = "linux")]
mod units;

use super::{Board, PanelCmd, Slow, Zone};
use crate::model::{AcqMode, Coupling, GenCh, Model, TrigMode};
use oos_hal::panelframe as panel;
use std::sync::Mutex;

/// The Rigol MHO900.
pub struct Mho;

/// What the screen asks of the board: the channels on (in order, none: nothing measured), the time base in s/div, the
/// trigger, peak detect, the logic analyser, and a depth the screen fixes (sample rate in Sa/s, points; `None` with depth Auto: the
/// recorded depth).
#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    pub chans: Vec<Chan>,
    pub tdiv: f64,
    pub trig: Trig,
    pub peak: bool,
    pub depth: Option<(f64, u32)>,
    /// the logic analyser on, with its pods' thresholds in V (`hw::read_la`)
    pub la: Option<[f64; 2]>,
    /// the sweep: AUTO (else NORMAL, also for a single), and the trigger's holdoff in s (`oos_hal::mho::sweep`)
    pub auto: bool,
    pub holdoff: f64,
    /// the horizontal position: the screen's centre relative to the trigger in s (`Model::delay`), as the DHO800/DHO900
    /// take it (`hz::prep`): positive shows more after the trigger
    pub delay: f64,
}

/// One channel on: its number (1 to 4), its scale at the BNC in V/div, the probe's ratio (the frames are volts at the
/// probe tip), offset at the BNC, AC coupling and bandwidth limit (`vertical::Vertical`), GND coupling (a flat line at
/// 0 V, the board stays at DC) and 50 ohm (`vertical::fifty`: at the scales recorded).
#[derive(Clone, Debug, PartialEq)]
pub struct Chan {
    pub ch: usize,
    pub scale: f64,
    pub probe: f64,
    pub vertical: oos_hal::mho::vertical::Vertical,
    pub gnd: bool,
    pub fifty: bool,
}

/// The edge trigger: its channel (1 to 4; the first channel on when that one is off), its level in V at the probe tip
/// and its slope.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trig {
    pub ch: usize,
    pub level: f64,
    pub slope: oos_hal::mho::tpu::Slope,
}

/// Generator 1 as the acquisition thread sets it (`units`): on, Hz, Vpp, offset in V, wave shape (`AFG_WAVES`), duty
/// and symmetry in %, the stored arbitrary wave's id.
pub type Gen = (bool, f64, f64, f64, usize, f64, f64, u32);

/// Time base from which the screen rolls (as on the DHO800/DHO900 and stock: 200 ms/div).
const ROLL_TDIV: f64 = 0.2;

/// The arbitrary wave of the demo generator: one period of samples.
pub(crate) static ARB: Mutex<Vec<f32>> = Mutex::new(Vec::new());

impl Board for Mho {
    const MAX_CHANNELS: usize = 4;
    const MAX_GENERATORS: usize = 2;
    const LIVE_BY_HAND: bool = true;

    /// the channel the board measures and its setting (`hw::Want`): applied by hand only (`oos-mho-live`)
    type Want = Want;
    /// generator 1 (`Gen`), set by the acquisition thread (`units`)
    type Gen = Gen;

    fn name(&self) -> &'static str {
        "MHO900"
    }

    fn want(&self, m: &Model) -> Self::Want {
        let chans = (0..4)
            .filter(|&c| m.ch[c].on)
            .map(|c| {
                let k = &m.ch[c];
                let probe = (k.probe as f64).max(1e-9);
                Chan {
                    ch: c + 1,
                    scale: (crate::model::VSCALES[k.vscale] * k.vfine) as f64,
                    probe,
                    vertical: oos_hal::mho::vertical::Vertical {
                        offset: k.offset as f64 / probe,
                        ac: k.coupling == Coupling::Ac,
                        bw_mhz: crate::model::BWS.get(k.bw).map_or(0, |b| b.1),
                    },
                    gnd: k.coupling == Coupling::Gnd,
                    fifty: k.coupling == Coupling::Dc50,
                }
            })
            .collect();
        Want {
            chans,
            tdiv: m.hw_time_per_div() as f64,
            trig: Trig {
                ch: m.trig_src.min(3) + 1,
                level: m.trig_level as f64,
                slope: match m.slope {
                    crate::model::Slope::Rise => oos_hal::mho::tpu::Slope::Rising,
                    crate::model::Slope::Fall => oos_hal::mho::tpu::Slope::Falling,
                    crate::model::Slope::Either => oos_hal::mho::tpu::Slope::Either,
                },
            },
            peak: m.acq == AcqMode::Peak,
            la: m.la_on().then(|| [m.la.thr(0) as f64, m.la.thr(1) as f64]),
            auto: m.trig_mode == TrigMode::Auto,
            holdoff: m.holdoff as f64,
            delay: m.delay as f64,
            depth: (m.mdepth != 0).then(|| {
                let (rate, depth) = m.srate_depth();
                (rate, depth.min(u32::MAX as u64) as u32)
            }),
        }
    }

    fn slow_mode(&self, m: &Model) -> Slow {
        // the stock rule of the DHO800/DHO900: Auto Roll on -> roll, off -> scan from 200 ms/div unless averaging
        let tdiv = m.hw_time_per_div() as f64 * 1.0001;
        if m.auto_roll && tdiv >= ROLL_TDIV {
            Slow::Roll
        } else if !m.auto_roll && tdiv >= ROLL_TDIV && m.acq != AcqMode::Average {
            Slow::Scan { delay: m.delay as f64, single: m.trig_mode == TrigMode::Single }
        } else {
            Slow::Off
        }
    }

    fn roll_tdiv(&self) -> f64 {
        ROLL_TDIV
    }

    fn trig_hyst_div(&self, _: f64, noise_reject: bool) -> f64 {
        if noise_reject {
            0.6
        } else {
            0.2
        }
    }

    #[cfg(target_os = "linux")]
    fn spawn(&self, _: super::Spawn) -> super::HwShared {
        // by hand only (oos-mho-live, after oos-fpgad mho-start set the board up): main keeps --hw for this board
        // where the platform drives no hardware (`LIVE_BY_HAND`)
        hw::spawn()
    }

    #[cfg(target_os = "linux")]
    fn live(&self, args: &[String]) -> Option<super::LiveShared> {
        // the first acquisition, by hand (oos-mho-live, docs/mho.md "First acquisition"): only with a snapshot
        let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned());
        let file = arg("--snapshot")?;
        let n = arg("--n").and_then(|v| v.parse().ok()).unwrap_or(4000);
        Some(live::spawn(file, n, arg("--period-ms").and_then(|v| v.parse().ok()).unwrap_or(30)))
    }

    fn dry(&self) {
        println!("# the MHO900 has no register sequences in OOS (docs/mho.md)");
    }

    fn seg_max(&self, _: &Model) -> Option<usize> {
        None
    }

    fn avg_hw(&self, _: &Model) -> bool {
        false
    }

    fn dvm_hw(&self) -> bool {
        false
    }

    fn mask_hw(&self) -> bool {
        false
    }

    fn zone_hw(&self) -> bool {
        false
    }

    fn uart_debug(&self, _: &Model) -> String {
        "no hardware protocol trigger on this board".into()
    }

    fn mask_map(&self, _: Option<&str>) -> Result<String, String> {
        Err("no hardware mask unit on this board".into())
    }

    fn mask_code(&self, _: f64, _: f64, _: f64, _: f64) -> f64 {
        0.0
    }

    fn mask_layout(&self, points: u32, _: u32) -> (usize, f64) {
        (super::MASK_COLUMNS, points as f64 / super::MASK_COLUMNS as f64)
    }

    fn vscale_steps_nv(&self) -> Vec<i64> {
        oos_hal::mho::board::scale_ladder()
    }

    fn dc50_max_scale(&self) -> Option<f32> {
        // as the stock system: asked for 2, 5 and 10 V/div at 50 ohm it set 1 V/div (verified on the unit: an MHO934's
        // recording, mho-dev-68, issue #248), so no 50 ohm setting above it is recorded
        Some(1.0)
    }

    fn couplings(&self) -> &'static [Coupling] {
        // 1 Mohm and 50 ohm inputs (data sheet)
        &[Coupling::Dc, Coupling::Ac, Coupling::Gnd, Coupling::Dc50]
    }

    fn gen(&self, g: &GenCh) -> Self::Gen {
        (g.on, g.freq, g.ampl, g.offset, g.wave, g.duty, g.symmetry, g.arb)
    }

    fn gen_max_hz(&self, g: &GenCh) -> f64 {
        let m = oos_hal::model::platform().limits.afg_max_hz;
        match g.wave {
            crate::model::AFG_DC => m.dc,
            crate::model::AFG_NOISE => m.noise,
            // the order of AFG_WAVES: Sine, Square, Ramp, Pulse, Noise, DC, Arb
            0 => m.sine,
            2 => m.ramp,
            3 => m.pulse,
            6 => m.arb,
            _ => m.square,
        }
    }

    fn gen_clamp(&self, ampl_nv: f64, offset_nv: f64, _: f64) -> (f64, f64) {
        // the 1 Vpp gear only (oos_hal::mho::afg)
        let (a, o) = (oos_hal::mho::afg::MAX_VPP * 1e9, oos_hal::mho::afg::MAX_OFFSET * 1e9);
        (ampl_nv.clamp(0.0, a), offset_nv.clamp(-o, o))
    }

    fn arb_store(&self, v: &[f32]) -> Option<u32> {
        if v.len() < 2 {
            return None;
        }
        *super::lock(&ARB) = v.to_vec();
        Some(1)
    }

    fn arb_parse(&self, text: &str) -> Vec<f32> {
        text.lines().filter_map(|l| l.split([',', ';', '\t', ' ']).find(|w| !w.is_empty())?.parse().ok()).collect()
    }

    fn arb_at(&self, phase: f64) -> f64 {
        let a = super::lock(&ARB);
        if a.is_empty() {
            return 0.0;
        }
        let i = ((phase.rem_euclid(1.0) * a.len() as f64) as usize).min(a.len() - 1);
        a[i] as f64
    }

    fn fpga_version(&self) -> u32 {
        0
    }

    fn temp_limits(&self) -> (f32, f32) {
        // the SoC's (the same RK3399 as on the DHO800/DHO900); no FPGA is read
        (85.0, 85.0)
    }

    fn thermal_zones(&self) -> Vec<Zone> {
        let zones = oos_hal::mho::board::thermal_zones(std::path::Path::new("/sys/class/thermal"));
        zones.into_iter().map(|(name, temp)| Zone { name, temp }).collect()
    }

    fn fan(&self) -> &'static str {
        "follows the SoC temperature (pwm-fan, thermal zone)"
    }

    fn clock_steps(&self) -> &'static [f64] {
        oos_hal::target::ACTIVE.clock_steps
    }

    // The front panel: UART0 and the MCU protocol of the DHO (frontpanel.md). Verified on an MHO934 (GitHub issue
    // #248): every key and knob sends the DHO's codes, and the LED frames switch all LEDs on and off. Its frames go to
    // the panel log, keys act as keys, and the LEDs are set as on the DHO (which bit is which LED on the MHO900 is not
    // yet verified on hardware). The power menu sends the DHO's power-off and restart frames: verified on an MHO934
    // with `oos-panel` (mho-dev-65) and from the menu (mho-dev-66, issue #248). No other command goes to the MCU (tools: oos-panel, docs/mho.md).
    fn panel_port(&self) -> (&'static str, u32) {
        ("/dev/ttyS0", 1_500_000)
    }

    fn panel_cmd(&self, c: PanelCmd) -> Vec<u8> {
        match c {
            PanelCmd::PowerOff => panel::frame(0x05, 0x01).to_vec(),
            PanelCmd::Restart => panel::frame(0x05, 0x03).to_vec(),
            PanelCmd::UiLoaded | PanelCmd::CancelPowerDown => Vec::new(),
        }
    }

    fn panel_leds(&self, mask: u32) -> Vec<Vec<u8>> {
        panel::led_frames(mask).iter().map(|f| f.to_vec()).collect()
    }

    fn panel_keys(&self, b: &mut Vec<u8>) -> Vec<u8> {
        let pieces = panel::take(b);
        #[cfg(all(target_os = "linux", not(test)))]
        log_panel(&pieces);
        panel::keys(&pieces)
    }
}

/// Where the frames of the panel MCU are written, for owners who try the panel (docs/mho.md); it stops at `LOG_MAX`.
#[cfg(all(target_os = "linux", not(test)))]
const PANEL_LOG: &str = "/tmp/oos-panel.log";
#[cfg(all(target_os = "linux", not(test)))]
const LOG_MAX: u64 = 1 << 20;

/// One line per frame (`frame cmd data`) and per run of skipped bytes (`skipped` and the bytes), with the time.
#[cfg(all(target_os = "linux", not(test)))]
fn log_panel(pieces: &[panel::Piece]) {
    use std::io::Write;
    if pieces.is_empty() || std::fs::metadata(PANEL_LOG).is_ok_and(|m| m.len() > LOG_MAX) {
        return;
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let mut text = String::new();
    let mut skipped = Vec::new();
    for p in pieces {
        match p {
            panel::Piece::Skipped(x) => skipped.push(format!("{:02x}", x)),
            panel::Piece::Frame(c, d) => {
                if !skipped.is_empty() {
                    text += &format!("{}.{:03} skipped {}\n", t.as_secs(), t.subsec_millis(), skipped.join(" "));
                    skipped.clear();
                }
                text += &format!("{}.{:03} frame {:02x} {:02x}\n", t.as_secs(), t.subsec_millis(), c, d);
            }
        }
    }
    if !skipped.is_empty() {
        text += &format!("{}.{:03} skipped {}\n", t.as_secs(), t.subsec_millis(), skipped.join(" "));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(PANEL_LOG) {
        let _ = f.write_all(text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: every shape taking the square's limit again, or a limit in the wrong place of AFG_WAVES.
    #[test]
    fn the_generator_limit_follows_the_shape() {
        let m = oos_hal::model::platform().limits.afg_max_hz;
        for (wave, hz) in [(0, m.sine), (1, m.square), (2, m.ramp), (3, m.pulse), (4, m.noise), (5, m.dc), (6, m.arb)] {
            let g = GenCh { wave, ..GenCh::STANDARD };
            assert_eq!(Mho.gen_max_hz(&g), hz, "{}", crate::model::AFG_WAVES[wave]);
        }
        // the limits measured on a unit (issue #4): a sine to 100 MHz, the other shapes to 25 MHz
        assert!(m.sine >= 100e6 && m.square >= 25e6 && m.ramp >= 25e6 && m.pulse >= 25e6);
        assert!(m.sine > m.square);
    }
}
