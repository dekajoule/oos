// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900's two generators (protocols/mho-acquisition.md section 12.5): the FPGA words of each, its waveform
//! memory, and the lines for the generator board's microcontroller (its relays). **Seen on an MHO98 under the stock
//! system** (issue #4): the output bit, the frequency word, square and noise, the amplitude and offset words, the relay
//! lines. **Verified on the unit** under OOS (the same MHO98, mho-dev-35 and -37): the offset, and that the output
//! needs the waveform memory filled, the square too: a square written there gave 1.08 Vpp at 1 kHz with the amplitude
//! word of 1 Vpp; square, noise and DC loaded by oos-ui read 1.034 Vpp at 1.000000 kHz, 0.99 Vpp of noise and the
//! offset's 0.304 V for DC (hp197). The memory reads back 0. From mho-dev-38 on (a start of the FPGA by OOS, not the
//! stock system's state): the output's scale words (`Regs::scale`) start at 0 and must be set, and noise plays the
//! memory in random order. Amplitude is set in the relays' gear of 1 Vpp (all relays off), from about
//! 0.8 to 2 Vpp in the stock system; OOS uses that gear for every amplitude. The generators' start, the serial DAC
//! link and the DAC sync request (`link_start`), moved here from the ADCs' start: **not yet verified on hardware**.

/// The generators' serial DAC link, shared by both (protocols/mho-acquisition.md section 12.5): the words of its set-up
/// in the stock start's order, 0x20004 last. What each word sets is not known; the values are the unit's own, from its
/// snapshot (OOS ships none, ADR 0013). The ADCs' start does not write them: the stock start sets the link up for the
/// generators, each time followed by the DAC sync request (`DAC_SYNC`).
pub const LINK: [u32; 17] = [
    0x20008, 0x2000c, 0x20010, 0x20014, 0x20018, 0x20024, 0x20028, 0x2002c, 0x20400, 0x20404, 0x20408, 0x2040c,
    0x2080c, 0x20810, 0x20814, 0x20818, 0x20004,
];
/// The block the link lies in, with the generators' digital multipliers (`Regs::ampl`) and the pulse 0x2003c of the
/// stock system's exit from its low-power mode: the generators' words, never an acquisition setting's.
pub const LINK_BLOCK: std::ops::RangeInclusive<u32> = 0x2_0000..=0x2_0fff;
/// The DAC sync request: the stock start writes 1, then 0, with no wait between, right after the link's words.
pub const DAC_SYNC: u32 = 0x1_0120;

/// The generators' start: the link's words with the values of the unit's snapshot `unit` (offset to value), then the
/// DAC sync request. Err naming the words the snapshot lacks; then nothing is to be written.
pub fn link_start(unit: &std::collections::BTreeMap<u32, u32>) -> Result<Vec<(u32, u32)>, String> {
    let missing: Vec<String> = LINK.iter().filter(|a| !unit.contains_key(a)).map(|a| format!("{:#x}", a)).collect();
    if !missing.is_empty() {
        return Err(format!("the snapshot lacks the generators' link words {}", missing.join(" ")));
    }
    let mut w: Vec<(u32, u32)> = LINK.iter().map(|a| (*a, unit[a])).collect();
    w.extend([(DAC_SYNC, 1), (DAC_SYNC, 0)]);
    Ok(w)
}

/// The frequency word's clock: f / 250 MHz x (2^51 - 1) (1 kHz: 0x2_18def416, read under the stock system).
pub const CLOCK_HZ: f64 = 250e6;
/// The amplitude word at 1 Vpp in the 1 Vpp gear (0.4806 of full scale; 0.8 Vpp: 0.3845), and the highest amplitude
/// OOS sets in it.
pub const FULL_VPP: f64 = 1.0 / 0.4806;
pub const MAX_VPP: f64 = 2.0;
/// The offset's PWM code at 0 V and per volt (0 V 0x0481, +0.5 V 0x0550, -0.5 V 0x03b3), and the offset OOS allows.
pub const OFFSET_ZERO: f64 = 0x0481 as f64;
pub const OFFSET_PER_V: f64 = (0x0550 - 0x03b3) as f64;
pub const MAX_OFFSET: f64 = 1.0;
/// The output's full scale in the first scale word (`Regs::scale`), without modulation.
pub const SCALE_FULL: u32 = 0x7fff;
/// The frequency word with noise on.
pub const NOISE_WORD: u64 = 0x20_0000_0000;

/// The words of generator `n` (1 or 2).
pub struct Regs {
    /// bit 0: the output
    pub out: u32,
    pub freq_lo: u32,
    pub freq_hi: u32,
    pub noise: u32,
    pub square: u32,
    /// 16 bits of full scale
    pub ampl: u32,
    /// bits 31:16: the offset's PWM code (bits 15:0 kept)
    pub offset: u32,
    /// the output's scale is the signed 16-bit sum of these two words (AM splits it between them): 0x7fff and 0 without
    /// modulation, as the stock system leaves them; both 0 after a start of the FPGA, and the output stays flat
    pub scale: [u32; 2],
}

pub fn regs(n: usize) -> Regs {
    let (base, ampl, offset, out) =
        if n == 2 { (0x23_0000, 0x2_0020, 0x1_0108, 0x5_0004) } else { (0x13_0000, 0x2_001c, 0x1_0100, 0x4_0004) };
    Regs {
        out,
        freq_lo: base + 0x28,
        freq_hi: base + 0x2c,
        noise: base + 0x6c,
        square: base + 0x7c,
        ampl,
        offset,
        scale: [base + 0x48, base + 0x4c],
    }
}

/// What a generator puts out: a wave from the memory (`table`), noise, or the offset alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Sine,
    Square,
    /// the rising part's share of the period, 0 to 1
    Ramp(f64),
    /// the high part's share of the period, 0 to 1
    Pulse(f64),
    /// the stored arbitrary wave (`table` takes its samples)
    Arb,
    Noise,
    /// the offset alone (amplitude 0)
    Dc,
}

/// A generator's waveform memory: 16384 signed 16-bit samples, two per word (8192 words), one period at full scale
/// (the amplitude word scales it), loaded with the output off; generator 1's from 0x100000, generator 2's from
/// 0x200000. **Verified on the unit** with a square (the first half of the words 0x7fff7fff, the second 0x80018001),
/// noise and DC, and that bits 15:0 hold the earlier sample (a step from high to low after an odd sample, mho-dev-38).
pub const TABLE_SAMPLES: usize = 16384;

pub fn table_base(n: usize) -> u32 {
    if n == 2 {
        0x20_0000
    } else {
        0x10_0000
    }
}

/// One period of `shape` as the memory's samples (full scale +-32767); `arb` the stored wave's samples (-1 to 1) for
/// `Shape::Arb`. DC is all zero (its level is the offset's). Noise plays the memory in random order, so its table
/// holds the values noise takes: each the sum of four pseudo-random draws (near a normal distribution), a fixed seed so
/// every start loads the same, scaled to full scale.
pub fn table(shape: Shape, arb: &[f32]) -> Vec<i16> {
    match shape {
        Shape::Noise => return noise(),
        Shape::Dc => return vec![0; TABLE_SAMPLES],
        _ => {}
    }
    let n = TABLE_SAMPLES;
    let full = 32767.0;
    (0..n)
        .map(|i| {
            let x = i as f64 / n as f64;
            let v = match shape {
                Shape::Sine => (2.0 * std::f64::consts::PI * x).sin(),
                Shape::Ramp(sym) => {
                    let s = sym.clamp(0.0, 1.0);
                    if x < s {
                        -1.0 + 2.0 * x / s
                    } else {
                        1.0 - 2.0 * (x - s) / (1.0 - s).max(1e-9)
                    }
                }
                Shape::Pulse(duty) => {
                    if x < duty.clamp(0.0, 1.0) {
                        1.0
                    } else {
                        -1.0
                    }
                }
                Shape::Arb if !arb.is_empty() => arb[(x * arb.len() as f64) as usize % arb.len()] as f64,
                _ => {
                    if x < 0.5 {
                        1.0
                    } else {
                        -1.0
                    }
                }
            };
            (v.clamp(-1.0, 1.0) * full).round() as i16
        })
        .collect()
}

/// Noise: xorshift32, each value the sum of four draws, scaled to full scale.
fn noise() -> Vec<i16> {
    let mut x = 0x2545_f491u32;
    let mut draw = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as i32 as f64
    };
    let v: Vec<f64> = (0..TABLE_SAMPLES).map(|_| (0..4).map(|_| draw()).sum()).collect();
    let peak = v.iter().fold(0.0f64, |m, a| m.max(a.abs()));
    v.iter().map(|a| (a / peak * 32767.0).round() as i16).collect()
}

/// The writes that load `samples` (`TABLE_SAMPLES` of them) into generator `n`'s memory: two per word, the earlier in
/// bits 15:0.
pub fn table_words(n: usize, samples: &[i16]) -> Vec<(u32, u32)> {
    let base = table_base(n);
    samples
        .chunks(2)
        .enumerate()
        .map(|(k, p)| (base + 4 * k as u32, (p.get(1).copied().unwrap_or(0) as u16 as u32) << 16 | p[0] as u16 as u32))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Out {
    pub on: bool,
    pub hz: f64,
    pub vpp: f64,
    pub offset: f64,
    pub shape: Shape,
}

pub fn freq_word(hz: f64) -> u64 {
    (hz.max(0.0) / CLOCK_HZ * ((1u64 << 51) - 1) as f64) as u64
}

/// A generator's scale in the 1 Vpp gear: the full scale of the amplitude word in Vpp, and the offset's PWM code at 0 V
/// and per volt. The stock system's differ from unit to unit and between a unit's two generators (`Scale::recorded`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    pub full_vpp: f64,
    pub offset_zero: f64,
    pub offset_per_v: f64,
}

/// The scale OOS takes without the unit's own recording: an MHO98's (`FULL_VPP`, `OFFSET_ZERO`, `OFFSET_PER_V`).
pub const SCALE: Scale = Scale { full_vpp: FULL_VPP, offset_zero: OFFSET_ZERO, offset_per_v: OFFSET_PER_V };

impl Default for Scale {
    fn default() -> Scale {
        SCALE
    }
}

/// The summary of `tools/mho-modulation.py` starts after this line.
pub const RECORDING_MARK: &str = "---- oos modulation ----";

impl Scale {
    /// Each generator's scale from the unit's own recording of the stock system (`tools/mho-modulation.py`, its
    /// summary after `RECORDING_MARK`): the amplitude word and the offset code the stock system set for a 1 Vpp sine
    /// at 0 V without modulation, and the offset code at +0.3 V for the slope (without it `SCALE`'s). None for a
    /// generator the recording does not hold; Err for a recording without the summary or with a value more than 10 %
    /// (the zero: 64 codes) from `SCALE`'s, which OOS does not take.
    pub fn recorded(text: &str) -> Result<[Option<Scale>; 2], String> {
        let (_, summary) = text.split_once(RECORDING_MARK).ok_or("no summary of mho-modulation.py")?;
        // per generator: amplitude word and offset code at 1 Vpp 0 V, offset code at 1 Vpp +0.3 V
        let mut seen: [(Option<u32>, Option<u32>, Option<u32>); 2] = [(None, None, None); 2];
        let (mut gen, mut at) = (0usize, None::<(f64, f64)>);
        for line in summary.lines() {
            let mut w = line.split_whitespace();
            match (w.next(), w.next(), w.next()) {
                (Some("gen"), Some(n), None) => (gen, at) = (n.parse().unwrap_or(0), None),
                (Some("state"), ..) => at = Self::plain_sine(line),
                (Some("fpga"), Some(a), Some(v)) if (1..=2).contains(&gen) => {
                    let (a, v) = (hex(a), hex(v));
                    let (Some(a), Some(v), Some((vpp, off))) = (a, v, at) else { continue };
                    let r = regs(gen);
                    let slot = &mut seen[gen - 1];
                    match (vpp == 1.0, off) {
                        (true, o) if o == 0.0 && a == r.ampl => slot.0 = slot.0.or(Some(v & 0xffff)),
                        (true, o) if o == 0.0 && a == r.offset => slot.1 = slot.1.or(Some(v >> 16)),
                        (true, o) if (o - 0.3).abs() < 1e-9 && a == r.offset => slot.2 = slot.2.or(Some(v >> 16)),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        let mut out = [None; 2];
        for (g, (ampl, zero, at_03)) in seen.into_iter().enumerate() {
            let (Some(ampl), Some(zero)) = (ampl, zero) else { continue };
            let s = Scale {
                full_vpp: 65535.0 / ampl as f64,
                offset_zero: zero as f64,
                offset_per_v: at_03.map_or(SCALE.offset_per_v, |c| (c as f64 - zero as f64) / 0.3),
            };
            let near = |v: f64, d: f64| (v / d - 1.0).abs() <= 0.1;
            if !near(s.full_vpp, SCALE.full_vpp)
                || (s.offset_zero - SCALE.offset_zero).abs() > 64.0
                || !near(s.offset_per_v, SCALE.offset_per_v)
            {
                return Err(format!("generator {}: {:?} is too far from {:?}", g + 1, s, SCALE));
            }
            out[g] = Some(s);
        }
        Ok(out)
    }

    /// (Vpp, offset) of a `state` line of a sine without modulation at up to 100 kHz (above it the stock system raises
    /// the amplitude word with the frequency), else None.
    fn plain_sine(line: &str) -> Option<(f64, f64)> {
        let field = |k: &str| line.split_whitespace().find_map(|f| f.strip_prefix(k));
        let hz: f64 = field("freq=")?.parse().ok()?;
        if field("func=") != Some("SIN") || field("mod=") != Some("0") || hz > 100e3 {
            return None;
        }
        Some((field("volt=")?.parse().ok()?, field("offs=")?.parse().ok()?))
    }
}

fn hex(s: &str) -> Option<u32> {
    u32::from_str_radix(s.strip_prefix("0x")?, 16).ok()
}

pub fn ampl_word(vpp: f64, scale: &Scale) -> u32 {
    (vpp.clamp(0.0, MAX_VPP) / scale.full_vpp * 65535.0).round().min(65535.0) as u32
}

/// The offset word: the PWM code in bits 31:16 over the kept bits 15:0 of `old`.
pub fn offset_word(v: f64, old: u32, scale: &Scale) -> u32 {
    let code = (scale.offset_zero + v.clamp(-MAX_OFFSET, MAX_OFFSET) * scale.offset_per_v).round().clamp(0.0, 65535.0);
    (code as u32) << 16 | (old & 0xffff)
}

/// The words for `o` on generator `n` at `scale` with the output off (`out_old`: the output word as read, `offset_old`
/// the offset word as read); the output bit goes on last, after the relays (`relays`).
pub fn words(n: usize, o: &Out, out_old: u32, offset_old: u32, scale: &Scale) -> Vec<(u32, u32)> {
    let r = regs(n);
    let f = if o.shape == Shape::Noise { NOISE_WORD } else { freq_word(o.hz) };
    vec![
        (r.out, out_old & !1),
        (r.noise, (o.shape == Shape::Noise) as u32),
        (r.square, (o.shape == Shape::Square) as u32),
        (r.freq_lo, f as u32),
        (r.freq_hi, (f >> 32) as u32),
        (r.ampl, if o.shape == Shape::Dc { 0 } else { ampl_word(o.vpp, scale) }),
        (r.offset, offset_word(o.offset, offset_old, scale)),
        (r.scale[0], SCALE_FULL),
        (r.scale[1], 0),
    ]
}

/// The lines to the generator board's microcontroller for generator `n`: the output relay, and before it is switched on
/// the gear relays 4 to 1 off (the 1 Vpp gear).
pub fn relays(n: usize, on: bool) -> Vec<String> {
    let line = |r: u32, v: u32| format!(":AFG:RELAY:CH{}:STATE {},{}\n", n, r, v);
    if on {
        let mut v: Vec<String> = (1..=4).rev().map(|r| line(r, 0)).collect();
        v.push(line(0, 1));
        v
    } else {
        vec![line(0, 0)]
    }
}

/// The microcontroller's identity query, and what its answer holds (`RIGOL,AFG(01),...` on an MHO98).
pub const IDN: &str = "*IDN?\n";
pub fn is_generator_board(answer: &str) -> bool {
    answer.contains("AFG")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: the frequency word's clock or width, the amplitude's full scale, the offset's zero or slope,
    // the offset word losing its low half, the output switched on before the relays, generator 2's block, the output's
    // scale left at 0 (a flat output after a start of the FPGA).
    #[test]
    fn the_words_are_the_stock_systems() {
        assert_eq!(freq_word(1e3), 0x2_18de_f416);
        assert_eq!(freq_word(1e6), 0x831_26e9_78d4);
        assert_eq!(ampl_word(1.0, &SCALE), (0.4806 * 65535.0f64).round() as u32);
        assert_eq!(offset_word(0.5, 0x1234, &SCALE) >> 16, 0x0550);
        assert_eq!(offset_word(-0.5, 0x1234, &SCALE), 0x03b3_1234);
        let o = Out { on: true, hz: 1e3, vpp: 1.0, offset: 0.0, shape: Shape::Square };
        let w = words(1, &o, 0x81, 0, &SCALE);
        assert_eq!(w[0], (0x4_0004, 0x80), "output off first");
        assert!(w.contains(&(0x13_007c, 1)) && w.contains(&(0x13_006c, 0)) && w.contains(&(0x1_0100, 0x0481_0000)));
        assert!(w.contains(&(0x13_0048, 0x7fff)) && w.contains(&(0x13_004c, 0)), "the output's scale");
        let n = words(2, &Out { shape: Shape::Noise, ..o }, 0, 0, &SCALE);
        assert!(n.contains(&(0x23_0028, 0)) && n.contains(&(0x23_002c, 0x20)) && n.contains(&(0x23_006c, 1)));
        let r = relays(1, true);
        assert_eq!((r[0].as_str(), r[4].as_str()), (":AFG:RELAY:CH1:STATE 4,0\n", ":AFG:RELAY:CH1:STATE 0,1\n"));
        assert!(is_generator_board("RIGOL,AFG(01),x,00.01.06"));
    }

    // Break it catches: the link written in address order (0x20004 not last), a word of another block or a multiplier
    // taken along, the sync request left at 1 or before the link, a snapshot without a link word taken as a whole one.
    #[test]
    fn the_link_is_set_up_in_the_stock_order_then_synced() {
        let mut unit: std::collections::BTreeMap<u32, u32> = LINK.iter().map(|&a| (a, a & 0xfff)).collect();
        unit.extend([(0x2001c, 0x1234), (0x20020, 0x5678), (0x2003c, 0), (0x1004, 9)]);
        let w = link_start(&unit).unwrap();
        assert_eq!(w.len(), LINK.len() + 2);
        assert_eq!(w[..2], [(0x20008, 0x008), (0x2000c, 0x00c)]);
        assert_eq!(w[LINK.len() - 1..], [(0x20004, 0x004), (DAC_SYNC, 1), (DAC_SYNC, 0)]);
        assert!(w.iter().all(|x| LINK_BLOCK.contains(&x.0) || x.0 == DAC_SYNC));
        assert!(!w.iter().any(|x| [0x2001c, 0x20020, 0x2003c].contains(&x.0)));
        assert!(
            LINK.iter().all(|a| LINK_BLOCK.contains(a))
                && [regs(1).ampl, regs(2).ampl].iter().all(|a| LINK_BLOCK.contains(a))
        );
        unit.remove(&0x20810);
        assert!(link_start(&unit).unwrap_err().contains("0x20810"));
    }

    // Break it catches: the square of the test on the unit not reproduced, a table of the wrong length, a sine that
    // does not start at 0 or misses its peak, a ramp's symmetry ignored, noise as two levels (the square's table gave
    // a random square on the unit) or with an offset, a noise table that changes between starts.
    #[test]
    fn the_memory_holds_one_period() {
        let sq = table_words(1, &table(Shape::Square, &[]));
        assert_eq!(sq.len(), 8192);
        assert_eq!(
            (sq[0], sq[4095].1, sq[4096].1, sq[8191]),
            ((0x10_0000, 0x7fff_7fff), 0x7fff_7fff, 0x8001_8001, (0x10_0000 + 4 * 8191, 0x8001_8001))
        );
        let sine = table(Shape::Sine, &[]);
        assert_eq!((sine[0], sine[4096], sine[12288]), (0, 32767, -32767));
        let ramp = table(Shape::Ramp(1.0), &[]);
        assert!(ramp[0] == -32767 && ramp[8192] == 0 && ramp[16383] > 32700);
        let arb = table(Shape::Arb, &[0.0, 1.0]);
        assert_eq!((arb[0], arb[8192]), (0, 32767));
        let noise = table(Shape::Noise, &[]);
        let mean = noise.iter().map(|&v| v as f64).sum::<f64>() / noise.len() as f64;
        let rms = (noise.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / noise.len() as f64).sqrt();
        assert_eq!((noise.len(), noise.iter().map(|v| v.unsigned_abs()).max()), (TABLE_SAMPLES, Some(32767)));
        assert!(mean.abs() < 1000.0 && rms > 6000.0 && rms < 16000.0, "noise mean {} rms {}", mean, rms);
        assert_eq!(noise, table(Shape::Noise, &[]), "the same table on every start");
        assert!(table(Shape::Dc, &[]).iter().all(|&v| v == 0));
        assert_eq!(table_words(2, &noise)[0].0, 0x20_0000);
    }

    // Break it catches: the scale of one generator taken for the other, a word of a modulated or a 100 MHz setting
    // taken as the 1 Vpp one, the offset's slope not from the +0.3 V code, a recording far off the known scale taken.
    // The words are an MHO934's under the stock system (issue #1160), where OOS's fixed scale set generator 1 1.7 % low.
    #[test]
    fn each_generator_takes_the_scale_of_the_units_recording() {
        let st =
            |v: &str, o: &str, f: &str, m: &str| format!("state out=1 func=SIN freq={f} volt={v} offs={o} mod={m}\n");
        let fpga = |a: u32, v: u32| format!("fpga {a:#x} {v:#010x}\n");
        let mut t = String::from("header lines\n---- oos modulation ----\nformat 1\ngen 1\n");
        t += &(st("1.000000E0", "0.000000", "1.000000E+8", "0") + &fpga(0x2001c, 0x8a32));
        t += &(st("1.000000E0", "0.000000", "1.000000E+4", "1") + &fpga(0x2001c, 0xc50e));
        t += &(st("1.000000E0", "0.000000", "1.000000E+4", "0") + &fpga(0x10100, 0x047f_1000) + &fpga(0x2001c, 0x7d2f));
        t += &(st("1.000000E0", "0.300000", "1.000000E+4", "0") + &fpga(0x10100, 0x04fc_1000));
        t += "gen 2\n";
        t += &(st("1.000000E0", "0.000000", "1.000000E+4", "0") + &fpga(0x10108, 0x0483_1000) + &fpga(0x20020, 0x7c30));
        let [g1, g2] = Scale::recorded(&t).unwrap();
        let (g1, g2) = (g1.unwrap(), g2.unwrap());
        assert_eq!(ampl_word(1.0, &g1), 0x7d2f);
        assert_eq!(ampl_word(1.0, &g2), 0x7c30);
        assert_eq!(offset_word(0.0, 0, &g1) >> 16, 0x047f);
        assert_eq!(offset_word(0.3, 0, &g1) >> 16, 0x04fc);
        assert_eq!((g2.offset_zero, g2.offset_per_v), (0x0483 as f64, SCALE.offset_per_v));
        assert!(Scale::recorded("no summary").is_err());
        let off = t.replace("0x00007d2f", "0x00006000");
        assert!(Scale::recorded(&off).unwrap_err().contains("generator 1"));
        assert_eq!(Scale::recorded(&t.replace("gen 2", "gen 3")).unwrap()[1], None);
    }
}
