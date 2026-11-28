// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The settings of the TinySA page: their rows in the TinySA menu (ui/setting_items.rs) and the commands `:TINYsa:STARt`,
//! `:TINYsa:STOP`, `:TINYsa:POINts`, `:TINYsa:RBW`, `:TINYsa:ATTenuation`, `:TINYsa:LNA`, `:TINYsa:MIRRor` and `:TINYsa:RUN` (the `:TINYsa` branch of scpi/dispatch.rs). The
//! page is reached by `:VIEW TINYsa`. They are keys of their own in a setup file, written together after the
//! magnetics (`store::setup_text`), so the keys of a setup file keep their order.
//!
//! Still written out by hand: the switch of the view and the refresh (menu rows of ui/tinysa.rs, no setting).

use super::{CustomIo, Scpi, Setting, Ty, Val};
use crate::model::{eng_ladder, si_short};

/// The slices, in the order of the docs table and of the setup file.
pub const SLICES: [&[Setting]; 1] = [&ALL];

/// The highest start and stop frequency of the menu's ladder, Hz (the Ultra reaches 5.3 GHz, the Ultra+ 7.3 GHz).
const F_MAX: f64 = 5e9;

/// The most points a sweep has (`scanraw` of the Ultra).
pub const POINTS_MAX: u32 = 450;

/// The resolution bandwidths the menu steps along, Hz; 0 is auto (the Ultra takes 0.2 to 850 kHz).
const RBW_STEPS: [f64; 13] = [0.0, 200.0, 500.0, 1e3, 2e3, 5e3, 10e3, 20e3, 50e3, 100e3, 200e3, 500e3, 850e3];

/// The next resolution bandwidth `d` steps from `x` along 1-2-5 from 200 Hz to 850 kHz, with 0 (auto) below 200 Hz.
fn rbw_step(x: f64, d: i32) -> f64 {
    let i = RBW_STEPS.iter().position(|&v| v + 1e-9 >= x).unwrap_or(RBW_STEPS.len() - 1);
    RBW_STEPS[(i as i32 + d).clamp(0, RBW_STEPS.len() as i32 - 1) as usize]
}

/// A resolution bandwidth the TinySA picks itself when it is 0.
fn auto_hz(f: f64) -> String {
    if f > 0.0 {
        si_short(f, "Hz")
    } else {
        "auto".into()
    }
}

/// The attenuation as a setup and a command write it: whole dB from -1 (auto) to 31, kept as the index `dB + 1` of the
/// menu's labels.
const ATTEN_IO: CustomIo = CustomIo {
    store: |v| (v.index() as i32 - 1).to_string(),
    load: |t| t.trim().parse::<i32>().map(|n| Val::Index((n.clamp(-1, 31) + 1) as usize)).map_err(|e| e.to_string()),
    query: |v| (v.index() as i32 - 1).to_string(),
    take: |a| a.trim().parse::<i32>().ok().filter(|n| (-1..=31).contains(n)).map(|n| Val::Index((n + 1) as usize)),
    labels: &[
        "auto", "0 dB", "1 dB", "2 dB", "3 dB", "4 dB", "5 dB", "6 dB", "7 dB", "8 dB", "9 dB", "10 dB", "11 dB",
        "12 dB", "13 dB", "14 dB", "15 dB", "16 dB", "17 dB", "18 dB", "19 dB", "20 dB", "21 dB", "22 dB", "23 dB",
        "24 dB", "25 dB", "26 dB", "27 dB", "28 dB", "29 dB", "30 dB", "31 dB",
    ],
    #[cfg(test)]
    values: "a whole number from -1 to 31 (-1 is auto)",
};

/// The rows of the page.
pub const ALL: [Setting; 8] = [
    Setting {
        key: "tinysa_start",
        scpi: Scpi::Cmd("STARt"),
        ty: Ty::Real { range: Some((0.0, 1e10)), shown: |x| si_short(x, "Hz") },
        label: "Start freq",
        #[cfg(test)]
        doc: "The first frequency of the sweep the TinySA takes. The menu steps 1-2-5 from 0 and keeps it below the \
              stop.",
        accept: None,
        step: Some(|m, _, d| {
            Val::F64(eng_ladder(m.tinysa_start, d, 1e3, F_MAX, true).min(m.tinysa_stop - 1e3).max(0.0))
        }),
        get: |m, _| Val::F64(m.tinysa_start),
        put: |m, _, v| m.tinysa_start = v.real(),
    },
    Setting {
        key: "tinysa_stop",
        scpi: Scpi::Cmd("STOP"),
        ty: Ty::Real { range: Some((0.0, 1e10)), shown: |x| si_short(x, "Hz") },
        label: "Stop freq",
        #[cfg(test)]
        doc: "The last frequency of the sweep the TinySA takes. The menu steps 1-2-5 and keeps it above the start.",
        accept: None,
        step: Some(|m, _, d| Val::F64(eng_ladder(m.tinysa_stop, d, 1e3, F_MAX, false).max(m.tinysa_start + 1e3))),
        get: |m, _| Val::F64(m.tinysa_stop),
        put: |m, _, v| m.tinysa_stop = v.real(),
    },
    Setting {
        key: "tinysa_points",
        scpi: Scpi::Cmd("POINts"),
        ty: Ty::U32 { min: 2, max: POINTS_MAX, step: 10, unit: "" },
        label: "Points",
        #[cfg(test)]
        doc: "The number of points of the sweep, 2 to 450; the menu steps by 10.",
        accept: None,
        step: None,
        get: |m, _| Val::U32(m.tinysa_points as u32),
        put: |m, _, v| m.tinysa_points = v.index(),
    },
    Setting {
        key: "tinysa_rbw",
        scpi: Scpi::Cmd("RBW"),
        ty: Ty::Real { range: Some((0.0, 850e3)), shown: auto_hz },
        label: "RBW",
        #[cfg(test)]
        doc: "The resolution bandwidth the TinySA sweeps with, in Hz; 0 leaves it to the TinySA (auto). It is sent \
              before every sweep (`rbw`, 0.2 to 850 kHz). The menu steps 1-2-5 from auto, then 200 Hz to 850 kHz.",
        accept: None,
        step: Some(|m, _, d| Val::F64(rbw_step(m.tinysa_rbw, d))),
        get: |m, _| Val::F64(m.tinysa_rbw),
        put: |m, _, v| m.tinysa_rbw = v.real(),
    },
    Setting {
        key: "tinysa_atten",
        scpi: Scpi::Cmd("ATTenuation"),
        ty: Ty::Custom(&ATTEN_IO),
        label: "Atten",
        #[cfg(test)]
        doc: "The input attenuation of the TinySA in dB, 0 to 31; below 0 (-1) leaves it to the TinySA (auto). It is \
              sent before every sweep (`attenuate`). The menu steps through auto and 0 to 31.",
        accept: None,
        step: None,
        get: |m, _| Val::Index((m.tinysa_atten.clamp(-1, 31) + 1) as usize),
        put: |m, _, v| m.tinysa_atten = v.index() as i32 - 1,
    },
    Setting {
        key: "tinysa_lna",
        scpi: Scpi::Cmd("LNA"),
        ty: Ty::Bool,
        label: "LNA",
        #[cfg(test)]
        doc: "The low-noise amplifier of the TinySA. It is sent before every sweep (`lna on` or `lna off`); it is off \
              after a start.",
        accept: None,
        step: None,
        get: |m, _| Val::Bool(m.tinysa_lna),
        put: |m, _, v| m.tinysa_lna = v.index() != 0,
    },
    Setting {
        key: "tinysa_mirror",
        scpi: Scpi::Cmd("MIRRor"),
        ty: Ty::Bool,
        label: "Mirror",
        #[cfg(test)]
        doc: "Shows the screen of the TinySA (a 480 x 320 capture) instead of the trace OOS draws from its levels.",
        accept: None,
        step: None,
        get: |m, _| Val::Bool(m.tinysa_mirror),
        put: |m, _, v| m.tinysa_mirror = v.index() != 0,
    },
    Setting {
        key: "tinysa_run",
        scpi: Scpi::Cmd("RUN"),
        ty: Ty::Bool,
        label: "Run",
        #[cfg(test)]
        doc: "Asks the TinySA for a new sweep (or capture) again and again while the page is shown; off takes one \
              only when Refresh is pressed. It is off after a start, so no port is opened before the page is used.",
        accept: None,
        step: None,
        get: |m, _| Val::Bool(m.tinysa_run),
        put: |m, _, v| m.tinysa_run = v.index() != 0,
    },
];
