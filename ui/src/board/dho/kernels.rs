// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The kernels of the DHO800/DHO900 (ADR 0083): NEON versions for the RK3399 of the kernels whose references are in
//! `oos_dsp::kernels`, portable versions laid out as NEON lanes, and the table `Board::kernels` hands out. On another
//! target the NEON versions are the references. The tests hold each version to its reference; they compare the NEON
//! versions only on an aarch64 host, the portable ones on every host.

use oos_dsp::kernels::Kernels;
#[cfg(target_arch = "aarch64")]
use oos_dsp::kernels::{grid_place, PHASES, POS_BITS, TAPS};

/// The table of this board.
#[cfg(target_arch = "aarch64")]
pub static KERNELS: Kernels = Kernels {
    min_max,
    word_extremes,
    lane_extremes,
    correct_lane,
    grid16_fixed,
    line_spans: oos_dsp::lines::planned,
    add_spans: blocks::add_spans,
    ..oos_dsp::kernels::REFERENCE
};
#[cfg(not(target_arch = "aarch64"))]
pub static KERNELS: Kernels =
    Kernels { correct_lane, line_spans: oos_dsp::lines::planned, ..oos_dsp::kernels::REFERENCE };

/// Specialise the native interleave widths once per record, not once per sample.
fn correct_lane(w: &mut [u16], stride: usize, lane: usize, offsets: &[i32; 8]) {
    fn apply<const S: usize>(w: &mut [u16], lane: usize, offsets: &[i32; 8]) {
        assert!(lane < S);
        let off = |x: &mut u16, p: usize| *x = (*x as i32).saturating_sub(offsets[p]).clamp(0, 65535) as u16;
        let (groups, cut) = w.as_chunks_mut::<S>();
        let (blocks, rest) = groups.as_chunks_mut::<8>();
        for block in blocks {
            for p in 0..8 {
                off(&mut block[p][lane], p);
            }
        }
        for (p, x) in rest.iter_mut().map(|g| &mut g[lane]).chain(cut.get_mut(lane)).enumerate() {
            off(x, p);
        }
    }
    match stride {
        1 => apply::<1>(w, lane, offsets),
        2 => apply::<2>(w, lane, offsets),
        4 => apply::<4>(w, lane, offsets),
        _ => oos_dsp::kernels::correct_lane(w, stride, lane, offsets),
    }
}

/// `oos_dsp::kernels::min_max` with four NEON accumulators of four lanes each (16 samples per step) instead of one
/// compare chain per sample, which bound the loop by the compare latency (fminnm/fmaxnm skip NaN as `f32::min`/`max`
/// do). The same values give the same extremes in any order; a zero may come back as -0.0 where the reference gave
/// +0.0 or the other way, as the reference allows.
#[cfg(target_arch = "aarch64")]
fn min_max(s: &[f32]) -> (f32, f32) {
    use core::arch::aarch64::*;
    let (blocks, rest) = s.as_chunks::<16>();
    // SAFETY: NEON is part of the aarch64 baseline; loads stay inside `s` (chunks of 16)
    let (mut a, mut b) = unsafe {
        let (mut n0, mut n1, mut n2, mut n3) = (
            vdupq_n_f32(f32::INFINITY),
            vdupq_n_f32(f32::INFINITY),
            vdupq_n_f32(f32::INFINITY),
            vdupq_n_f32(f32::INFINITY),
        );
        let (mut x0, mut x1, mut x2, mut x3) = (
            vdupq_n_f32(f32::NEG_INFINITY),
            vdupq_n_f32(f32::NEG_INFINITY),
            vdupq_n_f32(f32::NEG_INFINITY),
            vdupq_n_f32(f32::NEG_INFINITY),
        );
        for c in blocks {
            let p = c.as_ptr();
            let (a, b, d, e) = (vld1q_f32(p), vld1q_f32(p.add(4)), vld1q_f32(p.add(8)), vld1q_f32(p.add(12)));
            n0 = vminnmq_f32(n0, a);
            n1 = vminnmq_f32(n1, b);
            n2 = vminnmq_f32(n2, d);
            n3 = vminnmq_f32(n3, e);
            x0 = vmaxnmq_f32(x0, a);
            x1 = vmaxnmq_f32(x1, b);
            x2 = vmaxnmq_f32(x2, d);
            x3 = vmaxnmq_f32(x3, e);
        }
        (
            vminnmvq_f32(vminnmq_f32(vminnmq_f32(n0, n1), vminnmq_f32(n2, n3))),
            vmaxnmvq_f32(vmaxnmq_f32(vmaxnmq_f32(x0, x1), vmaxnmq_f32(x2, x3))),
        )
    };
    for &x in rest {
        a = a.min(x);
        b = b.max(x);
    }
    (a, b)
}

/// `oos_dsp::kernels::word_extremes` with NEON: whole groups of 8 samples through the de-interleaving loads
/// (ld1/ld2/ld4) for a stride of 1, 2 or 4 words, the rest and every other stride one by one. Identical output.
#[cfg(target_arch = "aarch64")]
fn word_extremes(w: &[u16], stride: usize, word: usize, a: usize, b: usize) -> (u16, u16) {
    use core::arch::aarch64::*;
    let (mut lo, mut hi) = (u16::MAX, u16::MIN);
    let mut i = a;
    // SAFETY: NEON is aarch64 baseline; every load reads 8 groups that lie inside `w` (checked by `end`)
    unsafe {
        let (mut vl, mut vh) = (vdupq_n_u16(u16::MAX), vdupq_n_u16(0));
        let end = |i: usize| (i + 8) * stride <= w.len() && i + 8 <= b;
        match stride {
            1 => {
                while end(i) {
                    let x = vld1q_u16(w.as_ptr().add(i));
                    (vl, vh) = (vminq_u16(vl, x), vmaxq_u16(vh, x));
                    i += 8;
                }
            }
            2 => {
                while end(i) {
                    let g = vld2q_u16(w.as_ptr().add(2 * i));
                    let x = if word == 0 { g.0 } else { g.1 };
                    (vl, vh) = (vminq_u16(vl, x), vmaxq_u16(vh, x));
                    i += 8;
                }
            }
            4 => {
                while end(i) {
                    let g = vld4q_u16(w.as_ptr().add(4 * i));
                    let x = match word {
                        0 => g.0,
                        1 => g.1,
                        2 => g.2,
                        _ => g.3,
                    };
                    (vl, vh) = (vminq_u16(vl, x), vmaxq_u16(vh, x));
                    i += 8;
                }
            }
            _ => {}
        }
        (lo, hi) = (lo.min(vminvq_u16(vl)), hi.max(vmaxvq_u16(vh)));
    }
    for i in i..b {
        let x = w[i * stride + word];
        lo = lo.min(x);
        hi = hi.max(x);
    }
    (lo, hi)
}

/// `oos_dsp::kernels::lane_extremes` with NEON: whole runs of 8 groups through the de-interleaving loads (ld1/ld2/ld4)
/// for a stride of 1, 2 or 4 words, every word of the group in its own pair of accumulators, so the groups are read
/// once for all words; the rest by the reference. Identical output. Not through `word_extremes` once per word: that
/// was 0.90 of decoding first at two channels on the host, against 0.74 for this one pass. Nor a safe loop left to the
/// compiler's autovectoriser (`chunks_exact` over 8 groups, two layouts of the accumulators): 1.5 to 8 times slower
/// on the host at strides 1 and 2 and on short columns, as fast only at stride 4 with 400 groups a column.
#[cfg(target_arch = "aarch64")]
fn lane_extremes(w: &[u16], stride: usize, a: usize, b: usize, lo: &mut [u16], hi: &mut [u16]) {
    use core::arch::aarch64::*;
    if !matches!(stride, 1 | 2 | 4) || b < a + 8 {
        return oos_dsp::kernels::lane_extremes(w, stride, a, b, lo, hi);
    }
    let (lo, hi) = (&mut lo[..stride], &mut hi[..stride]);
    // whole groups of the range, as the reference slices them (panics the same way)
    let g = &w[a * stride..b * stride];
    let whole = (b - a) / 8 * 8;
    // SAFETY: NEON is aarch64 baseline; every load reads 8 groups of `stride` words inside `g[..whole * stride]`
    unsafe {
        let p = g.as_ptr();
        let (mut l, mut h) = ([vdupq_n_u16(u16::MAX); 4], [vdupq_n_u16(0); 4]);
        let mut i = 0;
        while i < whole {
            match stride {
                1 => {
                    let x = vld1q_u16(p.add(i));
                    (l[0], h[0]) = (vminq_u16(l[0], x), vmaxq_u16(h[0], x));
                }
                2 => {
                    let x = vld2q_u16(p.add(2 * i));
                    (l[0], h[0]) = (vminq_u16(l[0], x.0), vmaxq_u16(h[0], x.0));
                    (l[1], h[1]) = (vminq_u16(l[1], x.1), vmaxq_u16(h[1], x.1));
                }
                _ => {
                    let x = vld4q_u16(p.add(4 * i));
                    (l[0], h[0]) = (vminq_u16(l[0], x.0), vmaxq_u16(h[0], x.0));
                    (l[1], h[1]) = (vminq_u16(l[1], x.1), vmaxq_u16(h[1], x.1));
                    (l[2], h[2]) = (vminq_u16(l[2], x.2), vmaxq_u16(h[2], x.2));
                    (l[3], h[3]) = (vminq_u16(l[3], x.3), vmaxq_u16(h[3], x.3));
                }
            }
            i += 8;
        }
        for k in 0..stride {
            (lo[k], hi[k]) = (vminvq_u16(l[k]), vmaxvq_u16(h[k]));
        }
    }
    for x in g[whole * stride..].chunks_exact(stride) {
        for k in 0..stride {
            (lo[k], hi[k]) = (lo[k].min(x[k]), hi[k].max(x[k]));
        }
    }
}

/// `oos_dsp::kernels::grid16_fixed` with NEON, four points a step: each point's 16 samples and taps are two vectors of
/// eight 16-bit lanes, multiplied into four 32-bit sums (smull/smlal on the low halves, smlal2 on the high ones), the
/// four points' sums added pairwise into one vector (two addp), turned into f32 (scvtf), multiplied by `back` and
/// added to `mid` (fmul, then fadd: the reference's two roundings), and stored together. Where the four points lie
/// before the same sample (at 5 ns/div about 58 points a sample) they share one load of the window. The points left
/// over at the end (fewer than four) are the reference's. The sums wrap at 32 bits as the reference's do, and the
/// float steps are the reference's in the same order: identical output for every input.
///
/// The windows are checked once, at the first and the last point of the steps (the positions go one way, so every
/// window lies between those two), and read without a check per point: the checks per point cost a fifth of the time.
#[cfg(target_arch = "aarch64")]
fn grid16_fixed(s: &[i16], taps: &[[i16; TAPS]], p: i64, dp: i64, (mid, back): (f32, f32), out: &mut [f32]) {
    use core::arch::aarch64::*;
    let (quads, rest) = out.as_chunks_mut::<4>();
    if let Some(steps) = quads.len().checked_sub(1) {
        let end =
            (4 * steps as i64 + 3).checked_mul(dp).and_then(|d| p.checked_add(d)).expect("the positions stay in i64");
        let inside = |p: i64| grid_place(p).0.checked_add(TAPS).is_some_and(|end| end <= s.len());
        assert!(inside(p) && inside(end), "a point's samples lie inside the record");
        assert!(taps.len() > PHASES, "a row for every phase");
    }
    let mut p = p;
    // SAFETY: NEON is aarch64 baseline. A window starts at `grid_place(p).0` for a point of `quads`, which the checks
    // above keep within `s.len() - TAPS` (a negative start wraps to a huge one and fails them too); a row is
    // `grid_place(p).1 <= PHASES < taps.len()`. Each load reads 8 lanes inside one `[i16; TAPS]`, each store one
    // `[f32; 4]` of `out`.
    unsafe {
        let (vmid, vback, s, taps) = (vdupq_n_f32(mid), vdupq_n_f32(back), s.as_ptr(), taps.as_ptr());
        let window = |p: i64| {
            let x = s.add(grid_place(p).0);
            (vld1q_s16(x), vld1q_s16(x.add(8)))
        };
        // the four 32-bit lanes of one point's dot product: lane l sums the taps l, l + 4, l + 8 and l + 12
        let dot = |(s0, s1): (int16x8_t, int16x8_t), p: i64| {
            let w = taps.add(grid_place(p).1).cast::<i16>();
            let (w0, w1) = (vld1q_s16(w), vld1q_s16(w.add(8)));
            let acc = vmull_s16(vget_low_s16(s0), vget_low_s16(w0));
            let acc = vmlal_high_s16(acc, s0, w0);
            let acc = vmlal_s16(acc, vget_low_s16(s1), vget_low_s16(w1));
            vmlal_high_s16(acc, s1, w1)
        };
        for q in quads {
            let (p1, p2, p3) = (p + dp, p + 2 * dp, p + 3 * dp);
            let [a, b, c, d] = if (p >> POS_BITS) == (p3 >> POS_BITS) {
                let w = window(p);
                [dot(w, p), dot(w, p1), dot(w, p2), dot(w, p3)]
            } else {
                [dot(window(p), p), dot(window(p1), p1), dot(window(p2), p2), dot(window(p3), p3)]
            };
            let sum = vpaddq_s32(vpaddq_s32(a, b), vpaddq_s32(c, d));
            vst1q_f32(q.as_mut_ptr(), vaddq_f32(vmid, vmulq_f32(vcvtq_f32_s32(sum), vback)));
            p += 4 * dp;
        }
    }
    oos_dsp::kernels::grid16_fixed(s, taps, p, dp, (mid, back), rest);
}

/// The board's `add_spans` (ADR 0083): blocks of a cache line, prefetched. Only the aarch64 table takes it; the tests
/// hold it to the reference on every host.
#[cfg(any(target_arch = "aarch64", test))]
mod blocks {
    use oos_dsp::columns::Drawn;

    /// u16 pixels in a cache line of the board (`PROFILE.line`): a block of `add_spans`.
    pub(super) const LINE: usize = super::super::profile::PROFILE.line / size_of::<u16>();
    const _: () = assert!(LINE > 0, "a cache line holds at least one u16");
    /// Blocks `add_spans` prefetches ahead: the ring holds `AHEAD + 1` blocks, so the block prefetched while block `k`
    /// is added is block `k + AHEAD + 1`.
    const AHEAD: usize = 4;
    /// Rows above which `add_spans` prefetches down a column, `DOWN` rows ahead.
    const TALL: usize = 4;
    const DOWN: usize = 8;
    /// Most rows of a block `add_spans` prefetches.
    const FETCH_ROWS: usize = 16;
    /// Most pixels in columns of more than `DOWN` rows, per two columns of the frame, for which a frame takes the blocks
    /// (see `add_spans`): 1.5 a column.
    const TALL_PER_TWO_COLUMNS: usize = 3;

    /// One block of `add_spans`: global columns `a..b`, the rows its spans cover (`rows.0 > rows.1`: none) and their
    /// pixels.
    #[derive(Clone, Copy, Default)]
    pub(super) struct Block {
        a: usize,
        b: usize,
        rows: (i16, i16),
        pixels: usize,
    }

    impl Block {
        pub(super) fn of((lo, hi): (&[i16], &[i16]), a: usize, b: usize) -> Block {
            // branchless, so that it runs as vectors: an empty column (lo > hi) adds no rows, no pixels
            let (mut r0, mut r1, mut pixels) = (i16::MAX, i16::MIN, 0i32);
            for (&x, &y) in lo[a..b].iter().zip(&hi[a..b]) {
                let on = x <= y;
                let n = if on { y as i32 - x as i32 + 1 } else { 0 };
                r0 = r0.min(if on { x } else { i16::MAX });
                r1 = r1.max(if on { y } else { i16::MIN });
                pixels += n;
            }
            let pixels = pixels as usize;
            // the contract's rows are the map's (`spans` clamps them): a block's sweep and prefetch index by them
            debug_assert!(r0 > r1 || r0 >= 0, "negative row {r0} in columns {a}..{b}");
            Block { a, b, rows: (r0, r1), pixels }
        }

        fn sweeps(&self) -> bool {
            self.rows.0 <= self.rows.1
                && oos_dsp::columns::sweep_pays((self.rows.1 - self.rows.0) as usize + 1, self.b - self.a, self.pixels)
        }
    }

    /// `oos_dsp::columns::add_spans` for the memory of the RK3399's small cores. There the maps of a drawer do not stay
    /// in the caches from one frame to the next (each frame's samples pass through the L2 the four small cores share),
    /// so nearly every line a span touches comes from memory, and the in-order core waits for each read-modify-write's
    /// line before the next. Measured on the unit (A53 counters, 4 channels at 1 us/div, a 100 kHz square): about a
    /// thousand L2 refills a frame in the adds, two thirds of their cycles stalled on loads, 270 ns a pixel down the
    /// square's edges (columns of up to 190 rows, a line each).
    /// Where the reference sweeps all the frame's rows, so does this. Otherwise the columns are taken in blocks of one
    /// line of a row (`LINE`, aligned to the map's lines): a block whose own spans are long is swept over its own rows
    /// (the flat stretches of a square: two or three rows, where the reference's sweep over all the frame's rows did
    /// not pay), the others are added column by column as the reference does. The lines of the block `AHEAD + 1`
    /// blocks on are prefetched for writing (`prfm pstl1keep`), and so is the row `DOWN` rows on down a column of more
    /// than `TALL` rows: the core waits for several lines at once instead of one after another.
    /// The blocks are taken only for a frame with some, but at most 1.5 a column (`TALL_PER_TWO_COLUMNS`), pixels in
    /// columns of more than `DOWN` rows (`tall_pixels`: the edges of a slow square, up to about six of some 245 rows
    /// on the screen), whose prefetch down those columns is most of the gain on the unit. Without such a column (a sine of a few periods, a trace of short spans: columns of a few rows whose
    /// level moves across a block) the blocks would mostly cost (on the host 1.3-1.6 of the reference's time; on the
    /// unit a 200 kHz sine at 1 us/div, whose blocks sweep around its peaks, was drawn slower). With many (a 1.35 MHz
    /// square or a 2 MHz sine at 1 us/div: 27 edges of some 245 rows, or columns of 9-15 rows over most of the
    /// screen) the workers drew 1-6 % more waveforms a second, but the UI thread's step and render took 40-50 % longer
    /// and more pictures came late: the many prefetches compete with it for the memory. Already at about 2.4 such
    /// pixels a column (a 500-750 kHz square, a 1.2 MHz sine at 1 us/div) the workers drew 8-10 % more, but every
    /// flicker window had more late pictures than main's. Both kinds take the reference's columns.
    /// Every pixel of a span gets `wgt` once, saturating, as in the reference: the same map for every input.
    pub(super) fn add_spans(map: &mut [u16], w: usize, lo_col: usize, spans: (&[i16], &[i16]), drawn: Drawn, wgt: u16) {
        add_lines::<LINE>(map, w, lo_col, spans, drawn, wgt)
    }

    /// `add_spans` with blocks of `L` pixels (`L` > 0; the board's is `LINE`). The same map for every `L`.
    pub(super) fn add_lines<const L: usize>(
        map: &mut [u16],
        w: usize,
        lo_col: usize,
        spans: (&[i16], &[i16]),
        drawn: Drawn,
        wgt: u16,
    ) {
        let (c0, c1, rmin, rmax, pixels) = drawn;
        if oos_dsp::columns::sweep_pays(rmax - rmin + 1, c1 - c0, pixels) {
            return oos_dsp::columns::add_spans(map, w, lo_col, spans, drawn, wgt);
        }
        if !(1..=TALL_PER_TWO_COLUMNS * (c1 - c0) / 2).contains(&tall_pixels(spans, (c0, c1))) {
            return oos_dsp::columns::add_columns(map, w, lo_col, spans, (c0, c1), wgt);
        }
        // a block ends where a line of the map's rows begins (the first row's lines; the others' alike when `w` is a
        // multiple of `L`)
        let skew = (map.as_ptr() as usize / 2) % L;
        let end = |a: usize| (a + L - (skew + a - lo_col) % L).min(c1);
        let fetch = |map: &[u16], k: &Block| {
            if k.sweeps() {
                let (x, y) = (k.a - lo_col, k.b - 1 - lo_col);
                for r in k.rows.0 as usize..=(k.rows.1 as usize).min(k.rows.0 as usize + FETCH_ROWS - 1) {
                    prefetch(map, r * w + x);
                    if !w.is_multiple_of(L) {
                        prefetch(map, r * w + y);
                    }
                }
            }
        };
        let mut ring = [Block::default(); AHEAD + 1];
        let (mut made, mut at) = (0, c0);
        while made <= AHEAD && at < c1 {
            ring[made] = Block::of(spans, at, end(at));
            (made, at) = (made + 1, ring[made].b);
        }
        for k in &ring[1..made] {
            fetch(map, k);
        }
        let mut k = 0;
        while k < made {
            let cur = ring[k % (AHEAD + 1)];
            if at < c1 {
                let next = Block::of(spans, at, end(at));
                fetch(map, &next);
                ring[made % (AHEAD + 1)] = next;
                (made, at) = (made + 1, next.b);
            }
            add_block(map, (w, lo_col), spans, &cur, wgt);
            k += 1;
        }
    }

    /// The pixels of the columns of `c0..c1` that have more than `DOWN` rows. One branchless pass (it runs as
    /// vectors); an empty column (lo > hi) has none.
    pub(super) fn tall_pixels((lo, hi): (&[i16], &[i16]), (c0, c1): (usize, usize)) -> usize {
        let n = lo[c0..c1].iter().zip(&hi[c0..c1]).map(|(&a, &b)| b.saturating_sub(a) as i32 + 1);
        n.map(|n| if n > DOWN as i32 { n as u32 } else { 0 }).sum::<u32>() as usize
    }

    /// The spans of block `k` added to `map` (`w` wide from global column `lo_col` on) as `add_spans` adds them: swept
    /// over the block's rows where that pays, else column by column, prefetching down the tall ones.
    fn add_block(map: &mut [u16], (w, lo_col): (usize, usize), (lo, hi): (&[i16], &[i16]), k: &Block, wgt: u16) {
        if k.sweeps() {
            let (x, y) = (k.a - lo_col, k.b - lo_col);
            for r in k.rows.0 as usize..=k.rows.1 as usize {
                let row = &mut map[r * w + x..r * w + y];
                let r = r as i16;
                for ((px, &a), &b) in row.iter_mut().zip(&lo[k.a..k.b]).zip(&hi[k.a..k.b]) {
                    // wgt where a <= r <= b, else 0, as the reference's sweep
                    let inside = ((a <= r) & (r <= b)) as u16;
                    *px = px.saturating_add(wgt & 0u16.wrapping_sub(inside));
                }
            }
            return;
        }
        for c in k.a..k.b {
            let (a, b) = (lo[c], hi[c]);
            // the reference's column: `b - a + 1` rows from row `a` (none when a > b)
            let n = (b as i32 - a as i32 + 1).max(0) as usize;
            let mut i = a.max(0) as usize * w + c - lo_col;
            if n > TALL {
                for j in 0..n.min(DOWN) {
                    prefetch(map, i + j * w);
                }
                for j in 0..n {
                    if j + DOWN < n {
                        prefetch(map, i + DOWN * w);
                    }
                    map[i] = map[i].saturating_add(wgt);
                    i += w;
                }
            } else {
                for _ in 0..n {
                    map[i] = map[i].saturating_add(wgt);
                    i += w;
                }
            }
        }
    }

    /// A hint to bring the line of `map[i]` into the first level cache for writing (`prfm pstl1keep`); nothing where `i`
    /// lies outside `map`, and nothing on another target. It changes no value.
    #[inline(always)]
    fn prefetch(map: &[u16], i: usize) {
        #[cfg(target_arch = "aarch64")]
        if let Some(x) = map.get(i) {
            let at: *const u16 = x;
            // SAFETY: a prefetch hint for the line of `x`, a valid reference: reads no value, writes nothing, never faults
            unsafe {
                core::arch::asm!("prfm pstl1keep, [{0}]", in(reg) at, options(nostack, preserves_flags, readonly))
            };
        }
        #[cfg(not(target_arch = "aarch64"))]
        let _ = (map, i);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn correction_matches_reference() {
        let offsets = [i32::MIN, -65536, -71, 0, 1, 90, 65536, i32::MAX];
        let codes = [0, 1, 40, 32768, 65500, 65534, 65535];
        for stride in 1..=4 {
            for lane in 0..stride {
                for n in (0..=17 * stride).chain([1003]) {
                    let mut actual: Vec<u16> = (0..n).map(|i| codes[i % codes.len()]).collect();
                    let mut expected = actual.clone();
                    (oos_dsp::kernels::REFERENCE.correct_lane)(&mut expected, stride, lane, &offsets);
                    (super::KERNELS.correct_lane)(&mut actual, stride, lane, &offsets);
                    assert_eq!(actual, expected, "stride {stride}, lane {lane}, length {n}");
                }
            }
        }
    }

    use super::KERNELS;
    use oos_dsp::kernels::REFERENCE;

    /// Values from a small generator, the same on every host.
    fn noise(n: usize, seed: u32) -> impl Iterator<Item = u32> {
        let mut x = seed;
        (0..n).map(move |_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            x >> 8
        })
    }

    /// Ranges around the vector widths (8 and 16 samples) and their multiples, inside `n` samples.
    fn ranges(n: usize) -> Vec<(usize, usize)> {
        let lens = [0, 1, 2, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 63, 64, 65, 200];
        let mut out = Vec::new();
        for a in [0, 1, 3, 8, 13] {
            out.extend(lens.iter().map(|l| (a, a + l)).filter(|&(_, b)| b <= n));
        }
        out.push((0, n));
        out.push((n, n));
        out
    }

    #[test]
    fn min_max_equals_its_reference() {
        let n = 1000;
        let mut signals: Vec<Vec<f32>> = vec![
            (0..n).map(|i| 0.9 * (i as f32 / 400.0 * std::f32::consts::TAU).sin()).collect(),
            (0..n).map(|i| i as f32 / n as f32 * 10.0 - 5.0).collect(),
            vec![0.25; n],
            vec![0.0; n],
            vec![f32::NAN; n],
            noise(n, 12345).map(|x| (x & 0xffff) as f32 / 65536.0 - 0.5).collect(),
            (0..n).map(|i| [f32::MAX, f32::MIN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -0.0][i % 6]).collect(),
        ];
        // NaN at every place of a vector step, and alone at the ends
        signals.push((0..n).map(|i| if i % 17 == 3 { f32::NAN } else { (i as f32 / 37.0).sin() }).collect());
        signals.push((0..n).map(|i| if i == 0 || i == n - 1 { f32::NAN } else { i as f32 }).collect());
        for v in &signals {
            for (a, b) in ranges(n) {
                // `==` on purpose: equal values, the sign of a zero is free (`oos_dsp::kernels::min_max`)
                let (x, y) = ((KERNELS.min_max)(&v[a..b]), (REFERENCE.min_max)(&v[a..b]));
                assert!(x.0 == y.0 && x.1 == y.1, "{a}..{b}: {x:?} against {y:?}");
            }
        }
    }

    #[test]
    fn word_extremes_equals_its_reference_bit_for_bit() {
        let n = 300;
        for stride in [1, 2, 3, 4, 8] {
            let mut records: Vec<Vec<u16>> = vec![
                noise(n * stride, 7).map(|x| x as u16).collect(),
                noise(n * stride, 99).map(|x| (x & 0xff) as u16 * 257).collect(),
                vec![0; n * stride],
                vec![u16::MAX; n * stride],
                (0..n * stride).map(|i| if i % 2 == 0 { 0 } else { u16::MAX }).collect(),
            ];
            // the extreme in one sample only, at a place a vector step and the rest both meet
            for at in [0, 7, 8, 15, 16, 250, n - 1] {
                let mut w = vec![1000u16; n * stride];
                w[at * stride..(at + 1) * stride].fill(3);
                records.push(w);
            }
            // a record that ends inside its last group
            records.push(noise(n * stride - 1, 5).map(|x| x as u16).collect());
            for w in &records {
                for word in 0..stride {
                    for (a, b) in ranges((w.len() - word).div_ceil(stride)) {
                        let (x, y) = (
                            (KERNELS.word_extremes)(w, stride, word, a, b),
                            (REFERENCE.word_extremes)(w, stride, word, a, b),
                        );
                        assert_eq!(x, y, "stride {stride} word {word} {a}..{b} of {}", w.len());
                    }
                }
            }
        }
    }

    // Break it catches: the vector loop of `lane_extremes` reading another word of a group, losing a group at a vector
    // step's edge or the rest after it, or leaving a lane at its start value
    #[test]
    fn lane_extremes_equals_its_reference_bit_for_bit() {
        let n = 300;
        for stride in [1, 2, 3, 4, 8] {
            let mut records: Vec<Vec<u16>> = vec![
                noise(n * stride, 7).map(|x| x as u16).collect(),
                noise(n * stride, 99).map(|x| (x & 0xff) as u16 * 257).collect(),
                vec![0; n * stride],
                vec![u16::MAX; n * stride],
                (0..n * stride).map(|i| if i % 2 == 0 { 0 } else { u16::MAX }).collect(),
            ];
            for at in [0, 7, 8, 15, 16, 250, n - 1] {
                let mut w = vec![1000u16; n * stride];
                w[at * stride..(at + 1) * stride].iter_mut().enumerate().for_each(|(k, x)| *x = 3 + k as u16);
                records.push(w);
            }
            for w in &records {
                for (a, b) in ranges(n) {
                    let (mut x, mut y) = (([7u16; 8], [7u16; 8]), ([7u16; 8], [7u16; 8]));
                    (KERNELS.lane_extremes)(w, stride, a, b, &mut x.0, &mut x.1);
                    (REFERENCE.lane_extremes)(w, stride, a, b, &mut y.0, &mut y.1);
                    assert_eq!(x, y, "stride {stride} {a}..{b}");
                }
            }
        }
    }

    // Break it catches: a lane that drops, doubles or shifts a tap, a pairwise sum that crosses or misses a point, the
    // shared window taken where the four points do not lie before one sample or from the wrong point, a row of
    // another point, the scale as a fused multiply-add or in another order, a point left unwritten or the rest after
    // the last whole step lost, a sum that saturates instead of wrapping at 32 bits as the reference's does.
    #[test]
    fn grid16_fixed_equals_its_reference_bit_for_bit() {
        use oos_dsp::kernels::{PHASES, POS_BITS, TAPS};
        let n = 300;
        let full = |x: u32| x as u16 as i16;
        let records: Vec<Vec<i16>> = vec![
            noise(n, 3).map(full).collect(),
            noise(n, 11).map(|x| ((x % 65535) as i32 - 32767) as i16).collect(),
            noise(n, 17).map(|x| (x % 9) as i16 - 4).collect(),
            vec![i16::MIN; n],
            vec![i16::MAX; n],
            (0..n).map(|k| if k % 2 == 0 { i16::MIN } else { i16::MAX }).collect(),
        ];
        let rows = |seed: u32, pick: &dyn Fn(u32) -> i16| -> Vec<[i16; TAPS]> {
            let v: Vec<i16> = noise((PHASES + 1) * TAPS, seed).map(pick).collect();
            v.as_chunks().0.to_vec()
        };
        let tables = [rows(5, &full), rows(23, &|x| (x % 24577) as i16 - 4096), vec![[i16::MIN; TAPS]; PHASES + 1]];
        let one = 1i64 << POS_BITS;
        // steps: 5 ns/div (58 points a sample), 50 ns/div, the quads straddling a sample, a sample and more, the
        // smallest, none, backwards
        let steps =
            [one / 58, one * 10 / 58, one / 4, one * 69 / 100, one, one * 21 / 10, 1, 0, -one / 7, -one * 13 / 10];
        let scales = [(0.0f32, 1.0f32), (0.731, 1.0 / 3.0), (-1234.5, 6.1e-9), (1e-3, 0.123_456_7), (5e6, -2.5e-5)];
        let mut cases = 0;
        for s in &records {
            for taps in &tables {
                for (k, &dp) in steps.iter().enumerate() {
                    for start in [0, 1, one / 3, one - 1, one / 2 + 77] {
                        // the first point at sample 7 (its window starts at 0), or far enough from the end to go
                        // backwards; then as many points as the record holds
                        let first = if dp < 0 { (n as i64 - 9) * one - 1 - start } else { 7 * one + start };
                        let room = if dp > 0 {
                            ((n as i64 - 8) * one - 1 - first) / dp + 1
                        } else if dp < 0 {
                            (first - 7 * one) / -dp + 1
                        } else {
                            500
                        };
                        for len in (0..=13).chain([room.min(4000) as usize]) {
                            let mid_back = scales[(k + len) % scales.len()];
                            let (mut want, mut got) = (vec![f32::NAN; len], vec![-f32::NAN; len]);
                            (REFERENCE.grid16_fixed)(s, taps, first, dp, mid_back, &mut want);
                            (KERNELS.grid16_fixed)(s, taps, first, dp, mid_back, &mut got);
                            let bad = want.iter().zip(&got).position(|(x, y)| x.to_bits() != y.to_bits());
                            assert!(bad.is_none(), "start {first} step {dp} point {bad:?} of {len}");
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert!(cases > 4000);
    }

    // Break it catches: a board grid that reads a window outside the samples instead of stopping as the reference does
    // (the check of the first and last point left out, or taken at another point than the last).
    #[test]
    fn grid16_fixed_stops_where_a_window_leaves_the_record() {
        use oos_dsp::kernels::{PHASES, POS_BITS, TAPS};
        let (s, taps, one) = (vec![1i16; 40], vec![[1i16; TAPS]; PHASES + 1], 1i64 << POS_BITS);
        // 8 points from sample 7 on, a sample apart: the last one's window starts at 7 and ends at the 23rd sample
        let run = |p: i64, dp: i64, len: usize| {
            let grid = |g: oos_dsp::kernels::Grid16Fixed| {
                std::panic::catch_unwind(|| g(&s, &taps, p, dp, (0.0, 1.0), &mut vec![0.0; len])).is_ok()
            };
            (grid(REFERENCE.grid16_fixed), grid(KERNELS.grid16_fixed))
        };
        assert_eq!(run(7 * one, one, 8), (true, true));
        // past the end at the last point of the steps, and at the first point going backwards from the start
        assert_eq!(run(7 * one, 4 * one, 8), (false, false));
        assert_eq!(run(30 * one, one, 4), (false, false));
        assert_eq!(run(10 * one, -one, 8), (false, false));
        // a window that leaves the record only at the first point (before sample 0), the last one inside
        assert_eq!(run(5 * one, one, 8), (false, false));
    }

    /// Records for the grid: sines, noise, steps, a flat one, the limits of f32's range, and one with a hole.
    fn records() -> Vec<Vec<f32>> {
        let n = 1500;
        let mut v: Vec<Vec<f32>> = vec![
            (0..n).map(|k| (k as f32 * 0.37).sin() + 0.1 * (k as f32 * 2.9).cos()).collect(),
            (0..n).map(|k| 0.8 * (k as f32 * 1.21).sin()).collect(),
            noise(n, 77).map(|x| (x & 0xffff) as f32 / 65536.0 - 0.5).collect(),
            (0..n).map(|k| if k % 40 < 20 { -1.5 } else { 2.5 }).collect(),
            vec![0.731; n],
            (0..n).map(|k| [f32::MAX / 2.0, f32::MIN / 2.0, 0.0][k % 3]).collect(),
            (0..20).map(|k| k as f32).collect(),
        ];
        let mut holed = v[0].clone();
        holed[700] = f32::NAN;
        v.push(holed);
        v
    }

    // Break it catches: a board table whose grid gives other bits than the reference's somewhere on the grid (phases,
    // sample windows, a shared window and four of their own, the points after the last whole step, the ends, a hole,
    // backwards grids).
    #[test]
    fn the_fixed_grid_with_this_table_is_the_reference_grid_bit_for_bit() {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for v in records() {
            for (x0, step, n) in [
                (-5.3, 0.0917, 4000),
                (3.1, 0.013, 3001),
                (100.0, 0.0371, 2000),
                (7.0 + 1.0 / 2048.0, 1.0, 1499),
                (1490.5, 0.002, 900),
                (-40.0, 0.25, 6001),
                (600.0, -0.3, 999),
                (0.0, 0.5, 1),
                (20.0, 1.0 / 58.0, 3600),
                (20.0 + 1.0 / 3.0, 1.0 / 5.8, 3600),
                (9.0, 0.69, 2000),
            ] {
                a.clear();
                b.clear();
                oos_dsp::interp::lanczos8_fixed(&v, x0, step, n, &mut a);
                oos_dsp::interp::lanczos8_fixed_with(&KERNELS, &v, x0, step, n, &mut b);
                assert_eq!(a.len(), b.len());
                let bad = a.iter().zip(&b).position(|(x, y)| x.to_bits() != y.to_bits());
                assert!(bad.is_none(), "len {} grid {x0} + k * {step}: {bad:?}", v.len());
            }
        }
    }

    // Break it catches: the board's lines kernel giving other spans than the reference for a view where the plan
    // applies (small and large steps, the edges of the picture, bands) or where it must hand over (a skipped column, a
    // gap, a huge row). The cases in `oos_dsp::lines` are the wide ones; these run through the table the pipeline calls.
    #[test]
    fn line_spans_equals_its_reference() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 40) as f32 / (1u64 << 24) as f32
        };
        let mut seen = 0;
        for step in [0.05f32, 0.27, 0.95, 1.5] {
            for (cols, hi) in [((0, 970), 448), ((243, 486), 448), ((0, 2), 448), ((960, 970), 3)] {
                for kind in 0..4 {
                    let n = 3600;
                    let mut x = -2.5f32;
                    let xs: Vec<f32> = (0..n)
                        .map(|_| {
                            x += step * next();
                            x
                        })
                        .collect();
                    let floors: Vec<i32> = xs.iter().map(|x| x.floor() as i32).collect();
                    let plan = oos_dsp::lines::Plan::new(&xs, &floors);
                    let v: Vec<f32> = (0..n)
                        .map(|k| match kind {
                            0 => 1.7 * (k as f32 * 0.05).sin(),
                            1 => {
                                if k % 7 < 3 {
                                    2.0
                                } else {
                                    -2.0
                                }
                            }
                            2 if k % 97 == 5 => f32::NAN,
                            2 => next() * 8.0 - 4.0,
                            _ if k % 211 == 9 => 5e30,
                            _ => next() * 8.0 - 4.0,
                        })
                        .collect();
                    let rows = oos_dsp::lines::Rows { cy: hi as f32 / 2.0, offset: -0.37, k_y: 56.0 };
                    let (mut want, mut got) = (Vec::new(), Vec::new());
                    (REFERENCE.line_spans)(&plan, &v, rows, cols, hi, &mut want);
                    (KERNELS.line_spans)(&plan, &v, rows, cols, hi, &mut got);
                    assert!(want == got, "step {step} cols {cols:?} kind {kind}");
                    seen += want.len();
                }
            }
        }
        assert!(seen > 10_000, "{seen} spans compared");
    }

    // Timing guard (tools/perf-guard.sh): the board's lines kernel against the reference on a sparse screen record
    // (3600 points over 970 columns, a noisy sine and a square edge now and then). With one rounding a column (the hull)
    // it took 0.34 of the reference's time on an M1 host, the pieces rounded one by one 0.63.
    #[test]
    #[ignore]
    fn perf_guard_line_spans() {
        let n = 3600;
        let xs: Vec<f32> = (0..n).map(|k| k as f32 * 970.0 / n as f32).collect();
        let floors: Vec<i32> = xs.iter().map(|x| x.floor() as i32).collect();
        let plan = oos_dsp::lines::Plan::new(&xs, &floors);
        let v: Vec<f32> = (0..n).map(|k| 1.5 * (k as f32 * 0.02).sin() + 0.02 * (k as f32 * 7.3).cos()).collect();
        let rows = oos_dsp::lines::Rows { cy: 224.0, offset: 0.0, k_y: 56.0 };
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let (old, new) = crate::perfguard::best_pair(
            crate::perfguard::ROUNDS,
            300,
            || {
                a.clear();
                (REFERENCE.line_spans)(&plan, &v, rows, (0, 970), 448, &mut a);
            },
            || {
                b.clear();
                (KERNELS.line_spans)(&plan, &v, rows, (0, 970), 448, &mut b);
            },
        );
        std::hint::black_box((&a, &b));
        let r = new.as_secs_f64() / old.as_secs_f64();
        println!("line_spans {n} points: reference {old:?}, board {new:?} (ratio {r:.2})");
        assert!(r <= 0.5, "the board's lines kernel must keep its gain: ratio {r:.2}");
    }

    /// Spans of one frame for `add_spans` over global columns `c0..c1` (indexed by global column, `n` long) on a map
    /// `h` rows high, of kind `kind`: flat noise of 1-3 rows around a level, a square with edges the height of the map
    /// (the 4-channel 1 us/div picture), single rows, random spans, ramps, full columns, sparse columns, short random
    /// spans of 1-4 rows, a sine of 1-3 periods; empty columns
    /// both ways (`spans`' MAX/MIN and a plain lo > hi).
    fn frame_spans(n: usize, (c0, c1): (usize, usize), h: usize, kind: u32, seed: u32) -> (Vec<i16>, Vec<i16>) {
        let mut r = noise(4 * n + 8, seed);
        let mut next = move || r.next().unwrap_or(0) as usize;
        let (mut lo, mut hi) = (vec![i16::MAX; n], vec![i16::MIN; n]);
        let top = h - 1;
        let level = |c: usize| match kind {
            1 => {
                if (c / 37).is_multiple_of(2) {
                    top / 5
                } else {
                    top - top / 5
                }
            }
            4 => c * top / n.max(1),
            _ => top / 2,
        };
        for c in c0..c1 {
            let x = next();
            let (a, b) = match kind {
                // flat noise and the square's levels, an edge where the level changes
                0 | 1 => {
                    let (l, m) = (level(c), level(c.saturating_sub(1)));
                    let (a, b) = (l.min(m).saturating_sub(x % 2), (l.max(m) + (x >> 3) % 2).min(top));
                    (a, b)
                }
                2 => (x % h, x % h),
                3 => {
                    let (a, b) = (x % h, (x >> 9) % h);
                    (a.min(b), a.max(b))
                }
                4 => (level(c), (level(c) + x % 3).min(top)),
                5 => (0, top),
                // a sine of 1-3 periods over the columns, each column to the next one's row (short spans that move)
                8 => {
                    let p = (seed % 3 + 1) as f32 * std::f32::consts::TAU / n.max(1) as f32;
                    let y = |c: usize| (top as f32 * (0.5 + 0.45 * (c as f32 * p).sin())) as usize;
                    (y(c).min(y(c + 1)), y(c).max(y(c + 1)))
                }
                // short spans of 1-4 rows anywhere (a noisy or fast trace)
                7 => {
                    let a = x % h;
                    (a, (a + (x >> 9) % 4).min(top))
                }
                _ => {
                    if x % 5 != 0 {
                        continue;
                    }
                    (x % h, ((x % h) + (x >> 7) % 9).min(top))
                }
            };
            match x % 23 {
                0 => continue,
                1 => (lo[c], hi[c]) = (5, 3),
                _ => (lo[c], hi[c]) = (a as i16, b as i16),
            }
        }
        (lo, hi)
    }

    /// What `spans` reports for them: columns, the rows all spans lie in, pixels (None without one).
    fn drawn_of(lo: &[i16], hi: &[i16], (c0, c1): (usize, usize)) -> Option<oos_dsp::columns::Drawn> {
        let on = || (c0..c1).filter(|&c| lo[c] <= hi[c]);
        let rmin = on().map(|c| lo[c] as usize).min()?;
        let rmax = on().map(|c| hi[c] as usize).max()?;
        Some((c0, c1, rmin, rmax, on().map(|c| (hi[c] - lo[c]) as usize + 1).sum()))
    }

    /// Holds `add` to the reference's `add_spans` over `n` hostile frames from `seed` on; (frames, swept whole by the
    /// reference's rule, in several blocks).
    fn hostile(add: oos_dsp::kernels::AddSpans, n: u32, seed: u32) -> (usize, usize, usize) {
        let (mut cases, mut swept, mut blocks) = (0, 0, 0);
        let mut pad = vec![0u16; 1024 * 456 + 64];
        for (case, seed) in (0..n).zip(noise(n as usize, seed)) {
            let ws = [1usize, 2, 7, 31, 32, 33, 63, 64, 65, 100, 243, 512, 970, 970, 1024, 1024];
            let hs = [1usize, 2, 3, 9, 64, 190, 300, 456, 456];
            let (w, h) = (ws[seed as usize % ws.len()], hs[(seed >> 4) as usize % hs.len()]);
            let lo_col = [0, 3, 200][(seed >> 7) as usize % 3];
            let a = lo_col + (seed >> 9) as usize % w;
            let b = (a + 1 + (seed >> 13) as usize % w).min(lo_col + w);
            let n = lo_col + w + 5;
            let kind = [0, 1, 1, 1, 2, 3, 4, 4, 5, 6, 6, 7, 8, 8][case as usize % 14];
            let (lo, hi) = frame_spans(n, (a, b), h, kind, seed);
            let Some(drawn) = drawn_of(&lo, &hi, (a, b)) else { continue };
            // the map at every offset of a line, prefilled near saturation and elsewhere
            let skew = (seed >> 3) as usize % 33;
            let mut x = noise(w * h, seed ^ 0x5a5a);
            let fill: Vec<u16> = (0..w * h)
                .map(|_| match x.next().unwrap_or(0) % 4 {
                    0 => 0,
                    1 => 65535 - (x.next().unwrap_or(0) % 30) as u16,
                    _ => x.next().unwrap_or(0) as u16,
                })
                .collect();
            let mut want = fill.clone();
            let got = &mut pad[skew..skew + w * h];
            got.copy_from_slice(&fill);
            let wgt = [24u16, 1, 40_000, 65_535][case as usize % 4];
            (REFERENCE.add_spans)(&mut want, w, lo_col, (&lo, &hi), drawn, wgt);
            add(got, w, lo_col, (&lo, &hi), drawn, wgt);
            assert!(
                got == &want[..],
                "case {case}: w {w} h {h} band {lo_col} columns {a}..{b} kind {kind} skew {skew}"
            );
            let (c0, c1, r0, r1, px) = drawn;
            let whole = oos_dsp::columns::sweep_pays(r1 - r0 + 1, c1 - c0, px);
            swept += whole as usize;
            // a frame in blocks, several of them
            blocks += (!whole && c1 - c0 >= 64) as usize;
            cases += 1;
        }
        (cases, swept, blocks)
    }

    // Break it catches: a block that ends a column early or late (a column added twice or left out), a block's rows
    // or its sweep taken from the block before or after (the ring of blocks ahead), a column of a block swept whose
    // rows lie outside the block's, the reference's sweep of all the frame's rows not taken where it pays, a tall
    // column cut short, the band's first column (`lo_col`) or the map's line offset mixed up, saturation, the
    // reference's columns taken for a frame whose first blocks gain nothing (sines, short spans) or not.
    #[test]
    fn add_spans_equals_its_reference_bit_for_bit() {
        // the board's version itself (the table holds it on aarch64 only)
        let (cases, swept, blocks) = hostile(super::blocks::add_spans, 3000, 7);
        // the reference's sweep and the blocks both compared
        assert!(
            swept > 50 && swept + 400 < cases && blocks > 100,
            "{swept} of {cases} swept whole, {blocks} in blocks"
        );
    }

    // The block is the board's cache line (`PROFILE.line`); the map is the same for any other line width.
    #[test]
    fn add_spans_is_the_same_for_other_line_widths() {
        assert_eq!(super::blocks::LINE, crate::board::dho::profile::PROFILE.line / 2);
        for (k, add) in [
            super::blocks::add_lines::<1> as oos_dsp::kernels::AddSpans,
            super::blocks::add_lines::<8>,
            super::blocks::add_lines::<16>,
            super::blocks::add_lines::<64>,
            super::blocks::add_lines::<128>,
        ]
        .into_iter()
        .enumerate()
        {
            let (cases, _, blocks) = hostile(add, 700, 31 + k as u32);
            assert!(cases > 500 && blocks > 20, "{cases} cases, {blocks} in blocks");
        }
    }

    // Which frames take the blocks: those with some, but at most 1.5 a column, pixels in columns of more than `DOWN`
    // rows (the edges of a slower square); not those with none (a sine of 2-6 periods, also two rows thicker, random
    // spans of 1-4 rows) or many (a square with an edge every 37 columns or 8 edges, a sine of 10 periods).
    #[test]
    fn add_spans_takes_the_blocks_only_for_a_few_tall_columns() {
        let (w, h) = (1024usize, 456usize);
        let square = |edges: usize| {
            let level = |c: usize| if (c * (edges + 1) / w).is_multiple_of(2) { 100i16 } else { 300 };
            let s: Vec<(i16, i16)> =
                (0..w).map(|c| (level(c).min(level(c.max(1) - 1)), level(c).max(level(c.max(1) - 1)) + 2)).collect();
            s.into_iter().unzip::<i16, i16, Vec<i16>, Vec<i16>>()
        };
        for (name, spans, want) in [
            ("a square with 2 edges", square(2), true),
            ("a square with 4 edges", square(4), true),
            ("a square with 7 edges", square(7), true),
            ("a square with 8 edges", square(8), false),
            ("a square with 21 edges", square(21), false),
            ("37-column square", frame_spans(w, (0, w), h, 1, 5), false),
            ("sine, 10 periods", sine_spans(w, h, 10.0, 150.0), false),
            ("sine, 16 periods", sine_spans(w, h, 16.0, 150.0), false),
            ("thick sine, 20 periods", thick(sine_spans(w, h, 20.0, 94.0)), false),
            ("sine, 2 periods", sine_spans(w, h, 2.0, 150.0), false),
            ("sine, 4 periods", sine_spans(w, h, 4.0, 150.0), false),
            ("sine, 6 periods", sine_spans(w, h, 6.0, 100.0), false),
            ("thick sine, 2 periods", thick(sine_spans(w, h, 2.0, 94.0)), false),
            ("thick sine, 5 periods", thick(sine_spans(w, h, 5.0, 94.0)), false),
            ("short random spans", frame_spans(w, (0, w), h, 7, 5), false),
        ] {
            let n = super::blocks::tall_pixels((&spans.0, &spans.1), (0, w));
            assert_eq!((1..=3 * w / 2).contains(&n), want, "{name}: {n} pixels in tall columns");
        }
        // empty columns, both kinds, have none; a column of 9 rows is tall, one of 8 not
        let (lo, hi) = (vec![i16::MAX, 5, 0, 0], vec![i16::MIN, 3, 7, 8]);
        assert_eq!(super::blocks::tall_pixels((&lo, &hi), (0, 3)), 0);
        assert_eq!(super::blocks::tall_pixels((&lo, &hi), (0, 4)), 9);
    }

    /// The spans a row thicker on both sides (a trace with noise).
    fn thick((lo, hi): (Vec<i16>, Vec<i16>)) -> (Vec<i16>, Vec<i16>) {
        (lo.iter().map(|&r| (r - 1).max(0)).collect(), hi.iter().map(|&r| r + 1).collect())
    }

    /// The spans of a sine of `periods` periods over `w` columns, `amp` rows high around the middle of `h` rows, as the
    /// line route draws it: each column from its own row to the next column's.
    fn sine_spans(w: usize, h: usize, periods: f32, amp: f32) -> (Vec<i16>, Vec<i16>) {
        let y = |c: usize| {
            let t = c as f32 * periods * std::f32::consts::TAU / w as f32;
            (h as f32 / 2.0 + amp * t.sin()).round().clamp(0.0, (h - 1) as f32) as i16
        };
        (0..w).map(|c| (y(c).min(y(c + 1)), y(c).max(y(c + 1)))).unzip()
    }

    // Timing guard (tools/perf-guard.sh): the board's `add_spans` against the reference on 4-channel frames at 1 us/div
    // (1024 x 456), on an M1 host. The view's square (two edges) with three flat channels of 2-3 rows: 0.66-0.70, guard
    // 0.9. A square of 6 edges (blocks taken): 0.95, guard 1.25. Frames that take the reference's columns after one
    // pass over the columns, without a tall column (sines of 2-6 periods, random spans of 1-4 rows) or with many
    // (squares with an edge every 37 columns, sines of 10 periods 150 rows high): 0.88-1.01, guard 1.1. The gain it is
    // for is the unit's memory.
    #[test]
    #[ignore]
    fn perf_guard_add_spans() {
        let (w, h) = (1024usize, 456usize);
        // the view's square: high for the first half of the screen, low for the second
        let level = |c: usize| if c < w / 2 { 100 } else { 300 };
        let (mut lo, mut hi) = (vec![0i16; w], vec![0i16; w]);
        for (c, x) in (0..w).zip(noise(w, 3)) {
            let (l, m) = (level(c), level(c.saturating_sub(1)));
            (lo[c], hi[c]) = ((l.min(m) - (x % 2) as usize) as i16, (l.max(m) + ((x >> 3) % 2) as usize) as i16);
        }
        let flat = || (1..4).map(|k| frame_spans(w, (0, w), h, 0, 11 + k));
        // a square of `n` edges, 200 rows each, a trace of 2-3 rows
        let edges = |n: usize| -> (Vec<i16>, Vec<i16>) {
            let level = |c: usize| if (c * (n + 1) / w).is_multiple_of(2) { 100i16 } else { 300 };
            (0..w)
                .zip(noise(w, 5))
                .map(|(c, x)| {
                    let (l, m) = (level(c), level(c.max(1) - 1));
                    (l.min(m) - (x % 2) as i16, l.max(m) + ((x >> 3) % 2) as i16)
                })
                .unzip()
        };
        let four = |f: &dyn Fn(u32) -> (Vec<i16>, Vec<i16>)| (0..4).map(f).collect::<Vec<_>>();
        type Frame = (Vec<i16>, Vec<i16>);
        let cases: [(&str, Vec<Frame>, f64); 9] = [
            ("the view's square", std::iter::once((lo, hi)).chain(flat()).collect(), 0.9),
            ("square, 6 edges", std::iter::once(edges(6)).chain(flat()).collect(), 1.25),
            ("37-column square", std::iter::once(frame_spans(w, (0, w), h, 1, 11)).chain(flat()).collect(), 1.1),
            ("4 x 37-column square", four(&|k| frame_spans(w, (0, w), h, 1, 11 + k)), 1.1),
            ("4 x sine, 2 periods", four(&|k| sine_spans(w, h, 2.0 + k as f32 * 0.1, 150.0)), 1.1),
            ("4 x sine, 4 periods", four(&|k| sine_spans(w, h, 4.0 + k as f32 * 0.1, 150.0)), 1.1),
            ("4 x sine, 6 periods", four(&|k| sine_spans(w, h, 6.0 + k as f32 * 0.1, 100.0)), 1.1),
            ("4 x sine, 10 periods", four(&|k| sine_spans(w, h, 10.0 + k as f32 * 0.1, 150.0)), 1.1),
            ("4 x short random spans", four(&|k| frame_spans(w, (0, w), h, 7, 11 + k)), 1.1),
        ];
        for (name, frames, limit) in cases {
            let drawn: Vec<_> = frames.iter().map(|(lo, hi)| drawn_of(lo, hi, (0, w)).expect("drawn")).collect();
            let (mut a, mut b) = (vec![vec![0u16; w * h]; 4], vec![vec![0u16; w * h]; 4]);
            let (old, new) = crate::perfguard::best_pair(
                crate::perfguard::ROUNDS,
                500,
                || {
                    for ((m, (lo, hi)), d) in a.iter_mut().zip(&frames).zip(&drawn) {
                        (REFERENCE.add_spans)(m, w, 0, (lo, hi), *d, 1);
                    }
                },
                || {
                    for ((m, (lo, hi)), d) in b.iter_mut().zip(&frames).zip(&drawn) {
                        (KERNELS.add_spans)(m, w, 0, (lo, hi), *d, 1);
                    }
                },
            );
            std::hint::black_box((&a, &b));
            let r = new.as_secs_f64() / old.as_secs_f64();
            println!("add_spans 4 channels at 1 us/div, {name}: reference {old:?}, board {new:?} (ratio {r:.2})");
            assert!(r <= limit, "the board's add_spans on the host, {name}: ratio {r:.2} (limit {limit})");
        }
    }

    // Timing guard (tools/perf-guard.sh): the board's grid against the reference on the sparse views' grids, one
    // screen record (3600 points, all inside the record) at 5 ns/div (58 points a sample), 50 ns/div (5.8) and 0.69
    // samples a point. On aarch64 the NEON grid keeps its gain (0.63 to 0.8 of the reference's time on an M1 host);
    // elsewhere the table holds the reference, never slower.
    #[test]
    #[ignore]
    fn perf_guard_lanczos8_fixed_grid() {
        let v: Vec<f32> = (0..3000).map(|k| (k as f32 * 0.37).sin() + 0.1 * (k as f32 * 2.9).cos()).collect();
        let n = 3600;
        let limit = if cfg!(target_arch = "aarch64") { 0.9 } else { 1.25 };
        for (x0, step) in [(20.0, 1.0 / 58.0), (20.0, 1.0 / 5.8), (9.0, 0.69)] {
            let (mut a, mut b) = (Vec::with_capacity(n), Vec::with_capacity(n));
            let (old, new) = crate::perfguard::best_pair(
                crate::perfguard::ROUNDS,
                200,
                || {
                    a.clear();
                    oos_dsp::interp::lanczos8_fixed(&v, x0, step, n, &mut a);
                },
                || {
                    b.clear();
                    oos_dsp::interp::lanczos8_fixed_with(&KERNELS, &v, x0, step, n, &mut b);
                },
            );
            let r = new.as_secs_f64() / old.as_secs_f64();
            println!("lanczos8_fixed {n} points, step {step:.4}: reference {old:?}, board {new:?} (ratio {r:.2})");
            assert!(r <= limit, "the board's grid must keep its gain: ratio {r:.2} at step {step}");
        }
    }
}
