// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900's ADC data lines (protocols/mho-acquisition.md, "ADC data lines"): each ADC sends its samples over 28
//! lines, each with an input delay of 32 taps in the FPGA. This module scans the taps of every line against the ADCs'
//! test pattern and loads, for every line of an ADC, the middle of its passing taps in one common window. **Verified on
//! the unit** (an MHO934, mho-dev-57, issue #248): it ends the samples far off the signal, over six starts. The words
//! are the ones the stock start was seen to use (a trace with `mho-poll`); what a set check bit means is **assumed**
//! (which value forms the windows changes from start to start). OOS runs it at every start unless
//! `/oos/mho-adc-lines-off` is there.

use super::acq;
use super::bus::Bus;

/// The ADC select (bits 19:12: 1 = ADC 0, 2 = ADC 1), the gray coding (bit 3) and the check's latch (bit 2).
pub const SELECT: u32 = 0x1014;
const SELECT_ADC: u32 = 0xff << 12;
const GRAY: u32 = 1 << 3;
const LATCH: u32 = 1 << 2;
/// The delay word: the tap in bits 8:0, a one-hot line mask in bits 27:12, bit 28 for lines 0 to 13, bit 29 for lines
/// 14 to 27. A write with bit 28 or 29 loads the tap into the masked lines; a write without them ends the load.
pub const DELAY: u32 = 0x1018;
const GROUP_LO: u32 = 1 << 28;
const GROUP_HI: u32 = 1 << 29;
/// The check of lines 0 to 13 and 14 to 27 against the test pattern, one bit per line in bits 13:0.
pub const CHECK: [u32; 2] = [0x1024, 0x1028];

/// Lines per ADC, lines per group (one check word, one group bit), taps per line.
pub const LINES: usize = 28;
const GROUP: usize = 14;
pub const TAPS: usize = 32;
/// The narrowest run of equal check bits taken as a window.
pub const MIN_RUN: usize = 9;

/// The ADC register whose bits 11:8 choose the output: test pattern while scanning, normal data otherwise.
pub const ADC_MODE: u32 = 0x0d;
const MODE_FIELD: u16 = 0xf << 8;
const MODE_TEST: u16 = 0x5 << 8;
pub const MODE_NORMAL: u16 = 0x2 << 8;

/// One ADC's scan: `grid[tap]` holds the 28 check bits at that tap, line 0 in bit 0.
pub type Grid = [u32; TAPS];

fn delay_word(tap: u32, lines: u32, groups: u32) -> u32 {
    (tap & 0x1ff) | (lines & 0xffff) << 12 | groups
}

/// The writes that load `tap` into every line of the selected ADC.
pub fn load_all(tap: u32) -> [(u32, u32); 2] {
    [(DELAY, delay_word(tap, 0xffff, GROUP_LO | GROUP_HI)), (DELAY, delay_word(tap, 0, 0))]
}

/// The writes that load `tap` into line `line` (0..28) of the selected ADC.
pub fn load_line(line: usize, tap: u32) -> [(u32, u32); 2] {
    let group = if line < GROUP { GROUP_LO } else { GROUP_HI };
    [(DELAY, delay_word(tap, 1 << (line % GROUP), group)), (DELAY, delay_word(tap, 0, 0))]
}

/// 0x1014 with ADC `adc` (0 or 1) selected and the gray coding off, from `base` (the recording's).
pub fn select(base: u32, adc: usize) -> u32 {
    (base & !(SELECT_ADC | GRAY | LATCH)) | ((adc as u32 + 1) << 12)
}

/// The ADC mode register's value `v` with the test pattern on (`test`) or the normal data.
pub fn mode(v: u16, test: bool) -> u16 {
    (v & !MODE_FIELD) | if test { MODE_TEST } else { MODE_NORMAL }
}

/// The runs of equal bits in `bits` (taps 0..TAPS) with a change on both sides: (first tap, length, bit).
fn bounded_runs(bits: &[bool; TAPS]) -> Vec<(usize, usize, bool)> {
    let mut runs = Vec::new();
    let mut start = 0;
    for t in 1..=TAPS {
        if t == TAPS || bits[t] != bits[start] {
            if start > 0 && t < TAPS {
                runs.push((start, t - start, bits[start]));
            }
            start = t;
        }
    }
    runs
}

fn line_bits(grid: &Grid, line: usize) -> [bool; TAPS] {
    std::array::from_fn(|t| grid[t] >> line & 1 != 0)
}

/// The value of the passing taps: the bit of most windows (bounded runs of at least `MIN_RUN`) over both ADCs' lines;
/// `None` without a window.
pub fn passing(grids: &[Grid]) -> Option<bool> {
    let (mut set, mut clear) = (0, 0);
    for g in grids {
        for l in 0..LINES {
            for (_, n, b) in bounded_runs(&line_bits(g, l)) {
                if n >= MIN_RUN {
                    if b {
                        set += 1
                    } else {
                        clear += 1
                    }
                }
            }
        }
    }
    match (set, clear) {
        (0, 0) => None,
        (s, c) => Some(s > c),
    }
}

/// The runs of equal bits in `bits` (taps 0..TAPS): (first tap, length, bit), the ones at the scan's ends included.
fn runs(bits: &[bool; TAPS]) -> Vec<(usize, usize, bool)> {
    let mut runs = Vec::new();
    let mut start = 0;
    for t in 1..=TAPS {
        if t == TAPS || bits[t] != bits[start] {
            runs.push((start, t - start, bits[start]));
            start = t;
        }
    }
    runs
}

fn median(mut v: Vec<usize>) -> Option<usize> {
    v.sort_unstable();
    v.get(v.len() / 2).copied()
}

/// One ADC's common window: the median middle and width of its lines' bounded runs of `pass` of at least `MIN_RUN`
/// taps; `None` without one.
pub fn window(grid: &Grid, pass: bool) -> Option<(usize, usize)> {
    let found: Vec<(usize, usize)> = (0..LINES)
        .flat_map(|l| bounded_runs(&line_bits(grid, l)))
        .filter(|&(_, n, b)| b == pass && n >= MIN_RUN)
        .map(|(s, n, _)| (s + n / 2, n))
        .collect();
    Some((median(found.iter().map(|f| f.0).collect())?, median(found.iter().map(|f| f.1).collect())?))
}

/// Each line's tap, all in the same window of the ADC so that every line takes the same sample: the middle of the
/// line's run of `pass` that holds the window's middle, else of its nearest such run below it, else above it. A run
/// cut off by the scan's end counts as `width` wide (its middle may lie on tap 0 or 31); a bounded run narrower than
/// `MIN_RUN` is no window. A line without a run gets the window's middle. `None` for every line without a window.
pub fn choose(grid: &Grid, pass: bool) -> [Option<u32>; LINES] {
    let Some((mid, width)) = window(grid, pass) else { return [None; LINES] };
    std::array::from_fn(|l| {
        let middle = |(s, n): (usize, usize)| -> usize {
            match (s == 0, s + n == TAPS) {
                (true, false) => (s + n).saturating_sub(width - width / 2),
                (false, true) => (s + width / 2).min(TAPS - 1),
                _ => s + n / 2,
            }
        };
        let cand: Vec<(usize, usize)> = runs(&line_bits(grid, l))
            .into_iter()
            .filter(|&(s, n, b)| b == pass && (n >= MIN_RUN || s == 0 || s + n == TAPS))
            .map(|(s, n, _)| (s, n))
            .collect();
        let holds = cand.iter().find(|&&(s, n)| (s..s + n).contains(&mid));
        let below = cand.iter().filter(|&&(s, n)| s + n <= mid).max_by_key(|&&(s, _)| s);
        let above = cand.iter().filter(|&&(s, _)| s > mid).min_by_key(|&&(s, _)| s);
        Some(holds.or(below).or(above).map_or(mid, |&r| middle(r)) as u32)
    })
}

/// What a calibration found: each ADC's scan, the passing value, each ADC's taps.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub grids: [Grid; 2],
    pub pass: Option<bool>,
    pub taps: [[Option<u32>; LINES]; 2],
}

impl Outcome {
    /// The scan and the taps as text for the log: per ADC and line the 32 check bits (tap 0 first) and the tap loaded.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!("ADC data lines: passing bit {:?}", self.pass)];
        for (a, g) in self.grids.iter().enumerate() {
            for l in 0..LINES {
                let bits: String = line_bits(g, l).iter().map(|&b| if b { '1' } else { '.' }).collect();
                let tap = self.taps[a][l].map_or("-".into(), |t| t.to_string());
                out.push(format!("ADC {} line {:2}: {} tap {}", a, l, bits, tap));
            }
        }
        out
    }
}

/// Scans both ADCs and loads the chosen taps. `base_1014` is the recording's 0x1014, written back at the end;
/// `adc_mode` the recording's ADC mode register of each ADC (its bits 11:8 must be the normal data, else nothing is
/// done); `sleep_us` waits. The acquisition must be stopped.
pub fn calibrate(
    bus: &mut dyn Bus,
    base_1014: u32,
    adc_mode: [u16; 2],
    sleep_us: &mut dyn FnMut(u64),
) -> Result<Outcome, String> {
    if adc_mode.iter().any(|&v| v & MODE_FIELD != MODE_NORMAL) {
        return Err(format!("ADC mode register {:#x} not at normal data: {:#06x?}", ADC_MODE, adc_mode));
    }
    let mut adc = |bus: &mut dyn Bus, n: usize, v: u16| {
        for (o, w) in acq::adc_write(n as u32, ADC_MODE, v).into_iter().flatten() {
            bus.wr(o, w);
            sleep_us(acq::ADC_SPI_WAIT_US);
        }
    };
    let mut grids = [[0u32; TAPS]; 2];
    for (n, &v) in adc_mode.iter().enumerate() {
        adc(bus, n, mode(v, true));
    }
    for (n, grid) in grids.iter_mut().enumerate() {
        let sel = select(base_1014, n);
        bus.wr(SELECT, sel);
        for (t, row) in grid.iter_mut().enumerate() {
            bus.apply(&load_all(t as u32));
            bus.wr(SELECT, sel | LATCH);
            bus.wr(SELECT, sel);
            *row = (bus.rd(CHECK[0]) & 0x3fff) | (bus.rd(CHECK[1]) & 0x3fff) << GROUP;
        }
    }
    let pass = passing(&grids);
    let taps = [choose(&grids[0], pass.unwrap_or(false)), choose(&grids[1], pass.unwrap_or(false))];
    for (n, lines) in taps.iter().enumerate().filter(|_| pass.is_some()) {
        bus.wr(SELECT, select(base_1014, n));
        if let Some((mid, _)) = window(&grids[n], pass.unwrap_or(false)) {
            bus.apply(&load_all(mid as u32));
        }
        for (l, tap) in lines.iter().enumerate() {
            if let Some(t) = tap {
                bus.apply(&load_line(l, *t));
            }
        }
    }
    for (n, &v) in adc_mode.iter().enumerate() {
        adc(bus, n, v);
    }
    bus.wr(SELECT, base_1014);
    let taps = if pass.is_some() { taps } else { [[None; LINES]; 2] };
    Ok(Outcome { grids, pass, taps })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: a line's tap off its window's middle, a run cut off by the scan's end centred as it is, a narrow
    // run taken, a line without a run left alone, the passing value taken from the wrong side.
    #[test]
    fn each_line_takes_the_middle_of_its_window() {
        // line 0: clear (passing) from tap 6 to 21 (16 taps), line 1: from 10 to 18 (9), line 2: from 0 to 20 (touches
        // the start: no window), line 3: a run of 5 only; every other line like line 0
        let mut g: Grid = [0; TAPS];
        for (t, row) in g.iter_mut().enumerate() {
            let mut w = (1u32 << LINES) - 1;
            for l in [0usize].into_iter().chain(4..LINES) {
                if (6..22).contains(&t) {
                    w &= !(1 << l);
                }
            }
            if (10..19).contains(&t) {
                w &= !(1 << 1);
            }
            if t < 21 {
                w &= !(1 << 2);
            }
            if (12..17).contains(&t) {
                w &= !(1 << 3);
            }
            *row = w;
        }
        assert_eq!(passing(&[g, g]), Some(false));
        let taps = choose(&g, false);
        assert_eq!(taps[0], Some(14));
        assert_eq!(taps[1], Some(14));
        // line 2's run is cut off at tap 0: taken as 16 wide, it ends at tap 20; line 3 has no window and gets the middle
        assert_eq!(taps[2], Some(13));
        assert_eq!(taps[3], Some(14));
        assert_eq!(taps[27], Some(14));
    }

    /// The scan of an MHO934 (issue #248, mho-dev-56), ADC 0 then ADC 1, tap 0 first, '1' a set check bit. On ADC 0 the
    /// lines 14 to 27 pass where lines 0 to 13 fail, with the changes at the same taps.
    const MHO934: [&str; 2 * LINES] = [
        "1111..............111111111111..",
        "111111.............1111111111111",
        "11111..............1111111111111",
        "111111...............11111111111",
        "111111...............11111111111",
        "11111...............111111111111",
        "11111.............11111111111111",
        "11111..............1111111111111",
        "1111..............1111111111111.",
        "11111.............11111111111111",
        "11111..............111111111111.",
        "1111.............1111111111111..",
        "11111.............1111111111111.",
        "1111..............1111111111111.",
        ".....1111111111111..............",
        ".....1111111111111..............",
        "......1111111111111.............",
        ".......1111111111111............",
        ".......111111111111.............",
        ".....1111111111111.............1",
        "......1111111111111.............",
        ".....111111111111..............1",
        "......1111111111111.............",
        "......111111111111..............",
        ".......1111111111111............",
        "......1111111111111.............",
        ".....11111111111111.............",
        "......1111111111111.............",
        "1111111111..............11111111",
        "1111111111..............11111111",
        "111111111111..............111111",
        "111111111111..............111111",
        "111111111111..............111111",
        "11111111111...............111111",
        "11111111111.............11111111",
        "111111111..............111111111",
        "11111111111..............1111111",
        "11111111111..............1111111",
        "11111111111..............1111111",
        "11111111111..............1111111",
        "1111111111..............11111111",
        "1111111111..............11111111",
        "11111111111..............1111111",
        "11111111111...............111111",
        "11111111111..............1111111",
        "1111111111..............11111111",
        "11111111111..............1111111",
        "11111111111...............111111",
        "1111111111..............11111111",
        "1111111111.............111111111",
        "11111111111.............11111111",
        "11111111111.............11111111",
        "11111111111.............11111111",
        "1111111111..............11111111",
        "1111111111..............11111111",
        "1111111111..............11111111",
    ];

    fn grid(rows: &[&str]) -> Grid {
        std::array::from_fn(|t| (0..LINES).fold(0, |w, l| w | ((rows[l].as_bytes()[t] == b'1') as u32) << l))
    }

    // Break it catches (dev-56 on that unit): lines 14 to 27 of ADC 0 left at the scan's last tap or put in the window
    // after the one of lines 0 to 13, so a sample's bits come from two samples.
    #[test]
    fn every_line_of_an_adc_takes_the_same_window() {
        let g = [grid(&MHO934[..LINES]), grid(&MHO934[LINES..])];
        assert_eq!(passing(&g), Some(false));
        assert_eq!(window(&g[0], false), Some((12, 14)));
        let a = choose(&g[0], false);
        assert!(a[..14].iter().all(|t| matches!(t, Some(10..=13))), "{a:?}");
        assert!(a[14..].iter().all(|&t| t == Some(0)), "{a:?}");
        let b = choose(&g[1], false);
        assert!(b.iter().all(|t| matches!(t, Some(16..=19))), "{b:?}");
    }

    // Break it catches: the group bit or the one-hot mask of a line wrong, the load not ended, the ADC select field or
    // the gray bit left as recorded.
    #[test]
    fn the_delay_and_select_words() {
        assert_eq!(load_all(7), [(DELAY, 0x3fff_f007), (DELAY, 7)]);
        assert_eq!(load_line(0, 9), [(DELAY, 0x1000_1009), (DELAY, 9)]);
        assert_eq!(load_line(13, 2), [(DELAY, 0x1200_0002), (DELAY, 2)]);
        assert_eq!(load_line(14, 11), [(DELAY, 0x2000_100b), (DELAY, 11)]);
        assert_eq!(select(0x1400_230d, 0), 0x1400_1301);
        assert_eq!(select(0x1400_2301, 1), 0x1400_2301);
        assert_eq!(mode(0x520f, true), 0x550f);
        assert_eq!(mode(0x550f, false), 0x520f);
    }

    /// A unit whose lines pass from tap 5 to 24 on ADC 0 and 8 to 27 on ADC 1 (check bit clear), and keep what was loaded.
    struct Unit {
        sel: u32,
        tap: u32,
        loaded: [[Option<u32>; LINES]; 2],
        writes: Vec<(u32, u32)>,
    }

    impl Bus for Unit {
        fn wr(&mut self, off: u32, v: u32) {
            self.writes.push((off, v));
            let adc = ((self.sel >> 12) & 0xff) as usize - 1;
            match off {
                SELECT => self.sel = v,
                DELAY => {
                    self.tap = v & 0x1ff;
                    let mask = (v >> 12) & 0xffff;
                    for l in 0..LINES {
                        let g = if l < GROUP { GROUP_LO } else { GROUP_HI };
                        if v & g != 0 && mask & (1 << (l % GROUP)) != 0 && mask != 0xffff {
                            self.loaded[adc][l] = Some(self.tap);
                        }
                    }
                }
                _ => {}
            }
        }
        fn rd(&mut self, off: u32) -> u32 {
            let adc = ((self.sel >> 12) & 0xff) as usize - 1;
            let ok = if adc == 0 { 5..25 } else { 8..28 };
            if ok.contains(&self.tap) {
                0
            } else {
                match off {
                    0x1024 | 0x1028 => 0x3fff,
                    _ => 0,
                }
            }
        }
    }

    // Break it catches: the scan on one ADC only, the taps loaded into the wrong ADC, 0x1014 or the ADC mode register
    // not set back, a scan with the ADC mode not at normal data.
    #[test]
    fn a_calibration_loads_each_adcs_middle_and_sets_everything_back() {
        let mut u = Unit { sel: 0x1400_1301, tap: 0, loaded: [[None; LINES]; 2], writes: vec![] };
        let o = calibrate(&mut u, 0x1400_2301, [0x520f, 0x520f], &mut |_| {}).unwrap();
        assert_eq!(o.pass, Some(false));
        assert!(u.loaded[0].iter().all(|&t| t == Some(15)), "{:?}", u.loaded[0]);
        assert!(u.loaded[1].iter().all(|&t| t == Some(18)), "{:?}", u.loaded[1]);
        assert_eq!(u.sel, 0x1400_2301);
        let last_adc: Vec<u32> = u.writes.iter().filter(|w| w.0 == acq::ADC_SPI).map(|w| w.1 & 0xffff).collect();
        assert_eq!(&last_adc[last_adc.len() - 4..], [0x520f, 0x520f, 0x520f, 0x520f]);
        assert_eq!(o.lines().len(), 1 + 2 * LINES);
        let mut v = Unit { sel: 0x1400_1301, tap: 0, loaded: [[None; LINES]; 2], writes: vec![] };
        assert!(calibrate(&mut v, 0x1400_2301, [0x550f, 0x520f], &mut |_| {}).is_err());
        assert!(v.writes.is_empty());
    }
}
