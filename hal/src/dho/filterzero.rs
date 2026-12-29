// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The zero of a channel moves with the filter of its front end (docs/protocols/self-cal.md 2.7): cal_vertical holds
//! one DAC zero code per configuration and block group, while several bandwidth limits and Auto read each group under
//! filters it was not measured with. The self-calibration measures how far the zero of every configuration moves over a
//! few filters (`measure`), OOS keeps the result apart from the calibration set (`FILE`), and `afe::configure_ch` adds
//! it to the zero of block group 0, whose filter the moves count from.

use crate::dho::afe::{Afe, Cal, Op};
use crate::dho::selfcal::CalHw;

/// File name of the table in OOS's cal directory (`calfile` container, a single file).
pub const FILE: &str = "filter_zero.hex";

/// A filter triple (a, b, c) of r2e (`afe::filter`).
type Filter = (u32, u32, u32);

/// The filter the shifts count from: the one of pass 1 (20M), which writes block group 0.
const REF: Filter = (0, 0, 5);

/// The filters measured, c rising within each (a, b); between two of them the shift is interpolated over c. They are
/// closer where the shift bends (unit scan, self-cal.md 2.7), and hold the filter of every pass.
const NODES: [Filter; 17] = [
    (0, 0, 0),
    (0, 0, 1),
    (0, 0, 2),
    (0, 0, 3),
    REF,
    (0, 0, 7),
    (0, 0, 10),
    (0, 0, 14),
    (0, 0, 20),
    (0, 0, 31),
    (0, 0, 43),
    (0, 0, 63),
    (1, 0, 1),
    (3, 3, 7),
    (3, 3, 12),
    (3, 3, 24),
    (3, 3, 63),
];

const VERSION: u32 = 1;
const RECORD: usize = 8 + 2 * NODES.len();

/// The shifts of one configuration of a channel: DAC codes to add to its zero under each filter of `NODES`, against
/// its zero under `REF`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shifts {
    pub ch: usize,
    pub g: [i32; 7],
    dac: [i16; NODES.len()],
}

impl Shifts {
    /// The shift under filter `f`; None for a family (a, b) that was not measured. Past the last filter of a family
    /// it stays at that one's.
    fn at(&self, f: Filter) -> Option<f64> {
        let family = || NODES.iter().zip(self.dac).filter(|(n, _)| (n.0, n.1) == (f.0, f.1));
        let below = family().rfind(|(n, _)| n.2 <= f.2);
        let above = family().find(|(n, _)| n.2 >= f.2);
        match (below, above) {
            (Some((p, x)), Some((q, y))) if q.2 > p.2 => {
                Some(x as f64 + (y as f64 - x as f64) * (f.2 - p.2) as f64 / (q.2 - p.2) as f64)
            }
            (Some((_, x)), _) | (None, Some((_, x))) => Some(x as f64),
            (None, None) => None,
        }
    }
}

impl std::fmt::Display for Shifts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DAC codes by filter:")?;
        NODES.iter().zip(self.dac).try_for_each(|((a, b, c), d)| write!(f, " {a}/{b}/{c} {d:+}"))
    }
}

/// The shifts of every configuration measured (empty: nothing measured, no zero is changed).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table(Vec<Shifts>);

impl Table {
    /// DAC codes to add to the zero configuration `g` of channel `ch` has in block group 0, under filter `f`; None when
    /// they were not measured.
    pub fn shift(&self, ch: usize, g: &[i32], f: Filter) -> Option<i32> {
        let s = self.0.iter().find(|s| s.ch == ch && g.starts_with(&s.g))?;
        Some(s.at(f)?.round() as i32)
    }

    /// Takes the channels `new` holds in place of this table's own.
    pub fn replace(&mut self, new: &[Shifts]) {
        self.0.retain(|s| !new.iter().any(|n| n.ch == s.ch));
        self.0.extend_from_slice(new);
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = VERSION.to_le_bytes().to_vec();
        for s in &self.0 {
            b.push(s.ch as u8);
            b.extend(s.g.map(|v| v as u8));
            b.extend(s.dac.iter().flat_map(|v| v.to_le_bytes()));
        }
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<Table> {
        let records = b.strip_prefix(&VERSION.to_le_bytes())?;
        if !records.len().is_multiple_of(RECORD) {
            return None;
        }
        let read = |r: &[u8; RECORD]| Shifts {
            ch: r[0] as usize,
            g: std::array::from_fn(|k| r[1 + k] as i32),
            dac: std::array::from_fn(|k| i16::from_le_bytes([r[8 + 2 * k], r[9 + 2 * k]])),
        };
        Some(Table(records.as_chunks::<RECORD>().0.iter().map(read).collect()))
    }

    /// The table in OOS's directory `oos_dir`; empty without a valid file.
    pub fn load(oos_dir: &str) -> Table {
        crate::dho::calfile::load_first(FILE, &[oos_dir])
            .and_then(|(b, _)| Table::from_bytes(crate::dho::calfile::parse(&b).ok()?))
            .unwrap_or_default()
    }
}

/// Puts the channels of `new` into the table of `oos_dir`, the other channels unchanged.
pub fn save(oos_dir: &str, new: &[Shifts]) -> Result<(), String> {
    use crate::dho::calfile;
    let mut t = Table::load(oos_dir);
    t.replace(new);
    calfile::save(oos_dir, FILE, &t.to_bytes(), calfile::now()).map_err(|e| format!("{FILE}: {e}"))
}

fn mean(hw: &mut dyn CalHw, ch: usize) -> Option<f64> {
    let mut sum = 0.0;
    for _ in 0..4 {
        sum += hw.adc_mean(ch)?;
    }
    sum.is_finite().then_some(sum / 4.0)
}

/// Measures the shifts of the configuration the channel is set to and settled in (`g`, scale `scale` nV/div, zero code
/// `zero`): the ADC mean under every filter with the DAC held, over the slope of half a division each way. Ends with
/// the DAC at `zero` and the filter `REF`. None when the ADC does not answer or does not follow the DAC.
pub fn measure(hw: &mut dyn CalHw, a: &mut Afe, cal: &Cal, g: [i32; 7], scale: f64, zero: i32) -> Option<Shifts> {
    let ch = a.ch;
    let program = |hw: &mut dyn CalHw, a: &mut Afe, f: Filter, dac: i32| {
        let mut o: Vec<Op> = Vec::new();
        a.hz_filter(&mut o, f);
        a.set_dac(&mut o, dac);
        hw.apply(&o);
    };
    let mut read = |f, dac| {
        program(hw, a, f, dac);
        hw.sleep_ms(60);
        mean(hw, ch)
    };
    let result = (|| {
        let half = ((0.5 * scale / 1e9 / cal.lsb(ch, g[0] as usize)).abs().round() as i32).clamp(4, 5000);
        let slope = (read(REF, zero + half)? - read(REF, zero - half)?) / (2 * half) as f64;
        // a step of half a division each way is 3750 codes: less than a tenth of it is no slope
        if slope.abs() * (half as f64) < 375.0 {
            return None;
        }
        let before = read(REF, zero)?;
        let mut seen = [0.0; NODES.len()];
        for (v, &f) in seen.iter_mut().zip(&NODES) {
            *v = read(f, zero)?;
        }
        // the mean of the two ends takes out a slow drift
        let base = (before + read(REF, zero)?) / 2.0;
        let dac = std::array::from_fn(|k| if NODES[k] == REF { 0 } else { ((base - seen[k]) / slope).round() as i16 });
        Some(Shifts { ch, g, dac })
    })();
    if result.is_none() {
        // A failed read can leave a test filter selected or the DAC half a division away.
        program(hw, a, REF, zero);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dho::afe::{bw, configure_ch, filter};

    /// Shifts of a made-up law (`c`, plus 100 for the (3, 3) family), in DAC codes against `REF`.
    fn law(f: Filter) -> i16 {
        f.2 as i16 + if f.0 == 3 { 100 } else { 0 } - 5
    }

    fn table(ch: usize, g: [i32; 7]) -> Table {
        Table(vec![Shifts { ch, g, dac: NODES.map(law) }])
    }

    const G: [i32; 7] = [1, 2, 2, 3, 0, 3, 0];

    // Breaks it catches: the filters of the passes not taken as measured; the (3, 3) filters read from the (0, 0) ones;
    // another channel's or another configuration's shift used.
    #[test]
    fn a_shift_between_two_filters_is_interpolated_in_its_family() {
        let t = table(1, G);
        for v in crate::dho::selfcal::PASS_BW {
            let f = filter(v, 0);
            assert_eq!(t.shift(1, &G, f), Some(law(f) as i32), "bandwidth {v:#x}");
        }
        assert_eq!(t.shift(1, &G, (0, 0, 1)), Some(-4));
        assert_eq!(t.shift(1, &G, (0, 0, 40)), Some(35));
        assert_eq!(t.shift(1, &G, (3, 3, 8)), Some(103));
        assert_eq!(t.shift(1, &G, (3, 3, 1)), Some(102), "below the family: its first filter");
        assert_eq!(t.shift(1, &G, (2, 0, 9)), None, "a family not measured");
        assert_eq!(t.shift(0, &G, (0, 0, 1)), None);
        assert_eq!(t.shift(1, &[0; 8], (0, 0, 1)), None);
    }

    #[test]
    fn the_file_keeps_the_channels_not_measured() {
        let dir = std::env::temp_dir().join(format!("oos-filterzero-{}", std::process::id()));
        let d = dir.to_str().unwrap();
        assert_eq!(Table::load(d), Table::default());
        save(d, &table(0, G).0).unwrap();
        save(d, &table(1, G).0).unwrap();
        let mut again = table(1, G).0;
        again[0].dac[0] = -321;
        save(d, &again).unwrap();
        let t = Table::load(d);
        assert_eq!(t.0, [table(0, G).0[0], again[0]]);
        let b = t.to_bytes();
        assert_eq!(Table::from_bytes(&b[..b.len() - 1]), None);
        assert_eq!(Table::from_bytes(&[2, 0, 0, 0]), None, "another version");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // Factory files hold zeros in groups 1 and 2 that do not fit the filters read with them (unit, self-cal.md 2.7).
    // Breaks it catches: the shift added to the zero of the group read instead of group 0; the zero changed for a
    // channel without shifts.
    #[test]
    fn the_set_up_of_a_channel_counts_from_group_0() {
        let set = |cal: &Cal, ch: usize, v: u32| {
            configure_ch(&mut Afe::new(ch), cal, 200_000_000, 0, v, 0, 1 << ch, false, None).1
        };
        let mut cal = crate::dho::madeup::afe_cal([0, 1, 2, 3]);
        // one zero per configuration, as in every file seen; the made-up tables give each row its own
        let zero = 32180;
        let mut block = cal.block(0, 1);
        block.iter_mut().for_each(|r| r.zero = zero);
        cal.set_block(0, 1, &block);
        let v = bw::mhz(200);
        let (plain, other) = (set(&cal, 1, v), set(&cal, 0, v));
        assert_ne!(plain.zero, zero, "the made-up groups have zeros of their own");
        cal.set_filter_zero(table(1, std::array::from_fn(|k| plain.g[k])));
        assert_eq!(set(&cal, 1, v).zero, zero + 35);
        assert_eq!(set(&cal, 1, bw::S20M).zero, zero);
        assert_eq!(set(&cal, 0, v), other);
    }
}
