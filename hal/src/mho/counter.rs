// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900's frequency counter: the DHO800/DHO900's (protocols/counter.md) at the same addresses, with other clocks
//! (protocols/mho-acquisition.md section 12.4). Its gate counts 4 ns (1 s: 0x0ee6b280, 0.25 s: 0x03b9aca0, **verified
//! on the unit** under the stock system). The tick of its time stamps is one ADC sample, 0.25 ns at 4 GSa/s, as on the
//! DHO800/DHO900 (0.8 ns at 1.25 GSa/s): **verified on the unit** under OOS (an MHO98, mho-dev-35, issue #4: the single
//! period of the 1 kHz probe compensation signal read 4000002 ticks, the counter 1.000000 kHz).
//!
//! The comparator's threshold: with the DHO800/DHO900's 0x8080 it switches at the screen's centre, without
//! hysteresis (an MHO934, mho-dev-51, issue #248); under the stock system it follows the trigger level (the same
//! MHO934). `start` takes the trigger level's comparator code instead: **assumed** that the threshold words take the
//! same code as the trigger's level words.

pub use crate::dho::counter::{gate_s, read, stop, Config, Mode, Raw, THRESHOLD};

/// The gate register's unit and the time stamps' tick.
pub const GATE_TICK: f64 = 4e-9;
pub const TICK: f64 = 0.25e-9;

/// The writes that start the counter on `c` from zero, its comparator at `threshold` (`THRESHOLD`, or a level's
/// comparator code: `level_code`).
pub fn start(c: &Config, threshold: u32) -> Vec<(u32, u32)> {
    crate::dho::counter::start_ticked(c, GATE_TICK, threshold)
}

/// The comparator code of a trigger level from its level A word (`tpu::levels`: the level's code in [15:0]).
pub fn level_code(level_a: u32) -> u32 {
    level_a & 0xffff
}

/// The signal's period from a reading with gate `gate_s` (`dho::counter::period` with the MHO900's tick).
pub fn period(r: &Raw, gate_s: f64) -> Option<f64> {
    crate::dho::counter::period_ticked(r, gate_s, TICK)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: the DHO's gate unit on the MHO900, the DHO's tick in the period, a slow signal's single period
    // dropped.
    #[test]
    fn the_gate_counts_4_ns() {
        let w = start(&Config { ch: 0, mode: Mode::Frequency, digits: 6 }, THRESHOLD);
        assert!(w.contains(&(crate::dho::counter::GATE, 0x0ee6_b280)));
        let q = start(&Config { ch: 0, mode: Mode::Frequency, digits: 3 }, THRESHOLD);
        assert!(q.contains(&(crate::dho::counter::GATE, 0x03b9_aca0)));
        // 1 kHz in a 1 s gate, the first edge 0.1 ms after the gate opens, the last 0.1 ms before it closes
        let edge = (0.1e-3 / TICK) as u64;
        let r = Raw { start: edge, end: edge, edges: 1000, freq_valid: true, ..Default::default() };
        assert!((period(&r, 1.0).unwrap() - 0.9998e-3 / 0.999).abs() < 1e-12);
        let slow = Raw { period: 8_000_000, period_valid: true, ..Default::default() };
        assert_eq!(period(&slow, 1.0), Some(2e-3));
    }

    // Break it catches: the threshold words left at the screen's centre, the level's hysteresis code taken instead of
    // the level's.
    #[test]
    fn the_threshold_takes_the_trigger_levels_code() {
        let (a, _) = crate::dho::tpu::levels(1.5e9, 0.3e9, 1e9, 1.0);
        let w = start(&Config { ch: 0, mode: Mode::Frequency, digits: 6 }, level_code(a));
        assert!(w.contains(&(crate::dho::counter::THRESHOLD_A, 0x8000 + 11_250)));
        assert!(w.contains(&(crate::dho::counter::THRESHOLD_B, 0x8000 + 11_250)));
    }
}
