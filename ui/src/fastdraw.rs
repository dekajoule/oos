// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Fast display path for the hardware source: a frame's raw samples go straight into the phosphor map, one vertical
//! span per screen column (min..max of the column's samples, joined to the previous column's last sample), instead
//! of the screen record of `wave::to_record` (software trigger over a tenth of a screen, then 3600 interpolated or
//! peak-detected points) for every frame. Used for dense views (at least one sample per column) with a plain edge
//! trigger; the hardware already put the edge at `pre` to within a sample or two, so the crossing is only refined
//! (sub-sample, by linear interpolation) near it.

/// The trigger refinement on the volts of a dense frame (`oos_dsp::edges::near`).
pub use oos_dsp::edges::near::{edge_smooth, EdgeSeek};

/// Helper threads the fast path spreads a batch over, besides the frame loop itself: one per core of
/// `helper_cores`; elsewhere all cores but two, at most four.
pub fn helpers() -> usize {
    match helper_cores().len() {
        0 => std::thread::available_parallelism().map_or(1, |n| n.get()).saturating_sub(2).min(4),
        n => n.min(4),
    }
}

/// The cores of the helpers: on a big.LITTLE SoC the frame loop and the acquisition thread keep the fast cores
/// (RK3399: two A72), the helpers take the small ones (four A53), but not the one the DMA completion poller spins
/// on (`dma_poller_cpu`): it gives the core up only every 100 polls, so a helper there waits for it, the frame loop
/// waits for the helper, and the end of the transfer is seen later. Found at the first batch (frames have come in,
/// so the poller has run).
fn helper_cores() -> &'static [usize] {
    static C: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        let little = crate::placement::little_core_list();
        let busy = std::fs::read_dir("/proc").ok().and_then(|d| dma_poller_cpu(d.flatten().map(|e| e.path())));
        let rest: Vec<usize> = little.iter().copied().filter(|&c| Some(c) != busy).collect();
        if rest.is_empty() {
            little
        } else {
            rest
        }
    })
}

/// The CPU of the busiest DMA completion poller (the xdma driver's kernel threads `cmpl_status_th<N>`, one bound to
/// each CPU, only the one serving the card-to-host engine works) among the process directories `procs`.
pub fn dma_poller_cpu(procs: impl Iterator<Item = std::path::PathBuf>) -> Option<usize> {
    procs
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())))
        .filter(|p| std::fs::read_to_string(p.join("comm")).is_ok_and(|c| c.starts_with("cmpl_status_th")))
        .filter_map(|p| std::fs::read_to_string(p.join("stat")).ok().and_then(|s| stat_time_cpu(&s)))
        .max_by_key(|&(t, _)| t)
        .filter(|&(t, _)| t > 0)
        .map(|(_, c)| c)
}

/// CPU time (utime + stime, ticks) and last CPU of a `/proc/<pid>/stat` line.
fn stat_time_cpu(s: &str) -> Option<(u64, usize)> {
    // the name in parentheses may hold spaces: the fields count from after its closing one (field 3, the state)
    let f: Vec<&str> = s.get(s.rfind(')')? + 1..)?.split_whitespace().collect();
    let num = |i: usize| f.get(i).and_then(|x| x.parse::<u64>().ok());
    Some((num(11)? + num(12)?, num(36)? as usize))
}

/// Runs `work` on the calling thread and on up to `n` helper threads on the small cores, all together; returns what
/// each gave, the calling thread's first.
fn together<R: Send>(n: usize, work: impl Fn() -> R + Sync) -> Vec<R> {
    if n == 0 {
        return vec![work()];
    }
    let work = &work;
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..n)
            .map(|_| {
                s.spawn(move || {
                    crate::placement::pin_to(helper_cores());
                    work()
                })
            })
            .collect();
        let mut out = vec![work()];
        out.extend(hs.into_iter().map(|h| h.join().expect("fast path helper")));
        out
    })
}

/// `items.iter().map(f).collect()` on the frame loop's thread and up to `helpers` helpers, in order. The items are
/// handed out one by one (a small core takes about twice as long as a fast one).
pub fn par_map<T: Sync, R: Send>(helpers: usize, items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let n = helpers.min(items.len().saturating_sub(1));
    if n == 0 {
        return items.iter().map(&f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let parts = together(n, || {
        let mut got = Vec::new();
        loop {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if i >= items.len() {
                return got;
            }
            got.push((i, f(&items[i])));
        }
    });
    let mut all: Vec<(usize, R)> = parts.into_iter().flatten().collect();
    all.sort_unstable_by_key(|x| x.0);
    all.into_iter().map(|x| x.1).collect()
}

/// `f` for every item, each item to one thread (the frame loop's or one of up to `helpers` helpers), handed out one by
/// one.
pub fn par_each<T: Send>(helpers: usize, items: Vec<T>, f: impl Fn(T) + Sync) {
    let n = helpers.min(items.len().saturating_sub(1));
    if n == 0 {
        items.into_iter().for_each(f);
        return;
    }
    let q = std::sync::Mutex::new(items.into_iter());
    together(n, || loop {
        // poisoned only when `next` panicked on another worker, whose panic the scope passes on
        let Some(x) = q.lock().ok().and_then(|mut q| q.next()) else { return };
        f(x);
    });
}

/// Screen mapping of one channel: x = (k - ti) * x_per_sample + x0 (columns), y = val * y_per_volt + y0 (rows). The
/// portable column pass's projection, so both take their sample boundaries from `Projection::column_edge`.
pub type Map = oos_dsp::columns::Projection;

/// One channel of a frame as `deposit` puts it on the screen: for each column from `c0` on, the first and last row its
/// samples cover (first > last: nothing in that column). Worked out once per frame; the rows are then added band by
/// band (`add_spans`), so even one channel is drawn on several cores.
pub struct Spans {
    pub c0: usize,
    pub rows: Vec<(i16, i16)>,
}

/// The `Spans` of `v` on a `w` x `h` map.
pub fn spans(w: usize, h: usize, v: &[f32], m: &Map) -> Spans {
    let mut out = Spans { c0: 0, rows: Vec::new() };
    if v.is_empty() || m.x_per_sample <= 0.0 {
        return out;
    }
    let k_of = |x: f64| m.ti + (x - m.x0) / m.x_per_sample;
    let first = |c: i64| (k_of(c as f64).ceil().max(0.0) as usize).min(v.len());
    let c0 = (((-m.ti) * m.x_per_sample + m.x0).floor() as i64).max(0);
    let c1 = ((((v.len() as f64 - m.ti) * m.x_per_sample + m.x0).ceil()) as i64).min(w as i64);
    if c1 <= c0 {
        return out;
    }
    out.c0 = c0 as usize;
    out.rows.reserve((c1 - c0) as usize);
    let hh = h as i32;
    let mut ka = first(c0);
    for c in c0..c1 {
        let kb = first(c + 1);
        if kb <= ka {
            out.rows.push((1, 0));
            continue;
        }
        let (mut mn, mut mx) = oos_dsp::kernels::min_max(&v[ka..kb]);
        if ka > 0 && v[ka - 1].is_finite() {
            mn = mn.min(v[ka - 1]);
            mx = mx.max(v[ka - 1]);
        }
        ka = kb;
        if mn.partial_cmp(&mx).is_none_or(|o| o.is_gt()) {
            out.rows.push((1, 0));
            continue;
        }
        let (ya, yb) = (mn * m.y_per_volt + m.y0, mx * m.y_per_volt + m.y0);
        let r0 = (ya.min(yb).round() as i32).max(0);
        let r1 = (ya.max(yb).round() as i32).min(hh - 1);
        out.rows.push(if r0 <= r1 { (r0 as i16, r1 as i16) } else { (1, 0) });
    }
    out
}

#[cfg(test)]
/// Adds `wgt` to the pixels of `s` that fall in `band`: rows `r_lo` .. `r_lo + band.len() / w` of a map `w` wide.
pub fn add_spans(band: &mut [u16], w: usize, r_lo: usize, s: &Spans, wgt: u16) {
    let r_hi = r_lo + band.len() / w;
    if r_hi == r_lo {
        return;
    }
    for (k, &(a, b)) in s.rows.iter().enumerate() {
        // rows are never negative (`spans` clamps them); an empty column has a > b
        let (a, b) = ((a as usize).max(r_lo), (b as usize).min(r_hi - 1));
        if a > b {
            continue;
        }
        let mut i = (a - r_lo) * w + s.c0 + k;
        for _ in a..=b {
            band[i] = band[i].saturating_add(wgt);
            i += w;
        }
    }
}

/// The fast path collects a screen's frames as differences: a span of rows r0..=r1 with weight w is +w at r0 and -w
/// at r1 + 1 of its column (wrapping u16), whatever its height; `fold_t` sums them up once a screen into the map.
/// Written into the map directly, every pixel of a tall span was another cache line (10 us/div, 4 channels, a 1 MHz
/// sine: about 2 ms a frame on the scope). A band of `bw` columns holds `h + 1` rows of them, row by row, so the sums
/// go down a row at a time over all its columns.
#[inline(always)]
pub fn diff_span(band: &mut [u16], bw: usize, x: usize, r0: usize, r1: usize, wgt: u16) {
    oos_dsp::columns::diff_span(band, bw, x, r0, r1, wgt);
}

/// `add_spans` into a band of the collecting differences (`diff_span`), or with `pixels` of saturating pixels
/// (`oos_dsp::columns::dot_span`, a call that collects pixels): `band` holds the columns `c_lo ..`, `h + 1` rows of
/// them.
pub fn add_spans_t(band: &mut [u16], h: usize, c_lo: usize, s: &Spans, wgt: u16, pixels: bool) {
    // one loop for each kind, each with its put inlined
    fn each(band: &mut [u16], h: usize, c_lo: usize, s: &Spans, put: impl Fn(&mut [u16], usize, usize, usize, usize)) {
        let bw = band.len() / (h + 1);
        for c in s.c0.max(c_lo)..(s.c0 + s.rows.len()).min(c_lo + bw) {
            let (r0, r1) = s.rows[c - s.c0];
            if r0 <= r1 {
                put(band, bw, c - c_lo, r0 as usize, r1 as usize);
            }
        }
    }
    if pixels {
        each(band, h, c_lo, s, |b, bw, x, r0, r1| oos_dsp::columns::dot_span(b, bw, x, r0, r1, wgt));
    } else {
        each(band, h, c_lo, s, |b, bw, x, r0, r1| diff_span(b, bw, x, r0, r1, wgt));
    }
}

/// The weight of a frame in the fast path's maps (`Ui::fast_draw_all`, `wave::Trace::record`).
pub const FAST_WEIGHT: u16 = 24;

/// `deposit_dots` into a band of collected dots (`fold_dots_t`): only the samples of its columns. Pixels with
/// saturating adds, not differences: a column of a dense frame holds thousands of samples on one row, and their
/// weights summed as differences wrapped past 65,535. Where the samples of a column stay on a row (a flat stretch),
/// a run of them is counted and added once; where the row changes often (a fast sine), each is added on its own,
/// without the test for the run. Which of the two a column takes follows the column before it; both give the same
/// sum, saturated.
pub fn deposit_dots_t(band: &mut [u16], h: usize, c_lo: usize, v: &[f32], m: &Map, wgt: u16) {
    if v.is_empty() || m.x_per_sample <= 0.0 {
        return;
    }
    let bw = band.len() / (h + 1);
    let c_hi = (c_lo + bw) as i64;
    let k_of = |x: f64| m.ti + (x - m.x0) / m.x_per_sample;
    let first = |c: i64| (k_of(c as f64).ceil().max(0.0) as usize).min(v.len());
    let c0 = (((-m.ti) * m.x_per_sample + m.x0).floor() as i64).max(c_lo as i64);
    let c1 = ((((v.len() as f64 - m.ti) * m.x_per_sample + m.x0).ceil()) as i64).min(c_hi);
    if c1 <= c0 {
        return;
    }
    let (mut ka, mut runs) = (first(c0), true);
    for c in c0..c1 {
        let kb = first(c + 1).max(ka);
        let xc = c as usize - c_lo;
        // the changes of row from one sample of the column to the next
        let mut changes = 0usize;
        if runs {
            // the run of dots on one row: row, count
            let (mut at, mut n) = (0usize, 0u32);
            for &x in &v[ka..kb] {
                let r = (x * m.y_per_volt + m.y0).round();
                // NaN fails both comparisons
                if r >= 0.0 && r < h as f32 {
                    if r as usize != at {
                        if n > 0 {
                            let cell = &mut band[at * bw + xc];
                            *cell = cell.saturating_add(n.saturating_mul(wgt as u32).min(u16::MAX as u32) as u16);
                            changes += 1;
                        }
                        (at, n) = (r as usize, 0);
                    }
                    n += 1;
                }
            }
            if n > 0 {
                let cell = &mut band[at * bw + xc];
                *cell = cell.saturating_add(n.saturating_mul(wgt as u32).min(u16::MAX as u32) as u16);
            }
        } else {
            let mut at = f32::NAN;
            for &x in &v[ka..kb] {
                let r = (x * m.y_per_volt + m.y0).round();
                changes += usize::from(r != at);
                at = r;
                if r >= 0.0 && r < h as f32 {
                    let cell = &mut band[r as usize * bw + xc];
                    *cell = cell.saturating_add(wgt);
                }
            }
        }
        // runs where at most a quarter of the samples change the row: below that the test for the run costs more
        // than it saves (host: a sine of 3 MHz at 1 us/div, about six samples a column)
        runs = 4 * changes <= kb - ka;
        ka = kb;
    }
}

/// Sums the collected differences `acc` (`diff_span`, bands of `band_cols` columns) of the rows `rows` up into the
/// row-major `map` (`w` x `h`) and clears them: down each band a row at a time, its columns side by side (vector
/// instructions), rows with nothing running pass the map by.
pub fn fold_t(map: &mut [u16], acc: &mut [u16], w: usize, h: usize, band_cols: usize, rows: std::ops::Range<usize>) {
    oos_dsp::columns::fold_packed_bands(map, acc, w, h, band_cols, rows).expect("invalid packed fold geometry");
}

/// `fold_t` for the bands of collected dots (`deposit_dots_t`, `dot_span`): the rows `rows` added to the map and
/// cleared, no sums down the columns.
pub fn fold_dots_t(
    map: &mut [u16],
    acc: &mut [u16],
    w: usize,
    h: usize,
    band_cols: usize,
    rows: std::ops::Range<usize>,
) {
    oos_dsp::columns::fold_dot_bands(map, acc, w, h, band_cols, rows).expect("invalid packed fold geometry");
}

/// The first fold: differences column by column (`h + 1` a column), summed down the columns in tiles (the reference
/// of the test, and the bench's baseline).
#[cfg(test)]
fn fold_t_cols(map: &mut [u16], acc: &mut [u16], w: usize, h: usize, rows: std::ops::Range<usize>) {
    const T: usize = 32;
    let hp = h + 1;
    let (r_lo, r_end) = (rows.start.min(h), (rows.end.min(h) + 1).min(hp));
    if r_lo >= r_end {
        return;
    }
    let mut run = vec![0u16; w];
    for ra in (r_lo..r_end).step_by(T) {
        let rb = (ra + T).min(r_end);
        for ca in (0..w).step_by(T) {
            for c in ca..(ca + T).min(w) {
                let col = &mut acc[c * hp + ra..c * hp + rb];
                let mut v = run[c];
                if v == 0 && col.iter().fold(0u16, |a, &x| a | x) == 0 {
                    continue;
                }
                for (j, x) in col.iter_mut().enumerate() {
                    v = v.wrapping_add(*x);
                    *x = 0;
                    let r = ra + j;
                    if v != 0 && r < h {
                        let i = r * w + c;
                        map[i] = map[i].saturating_add(v);
                    }
                }
                run[c] = v;
            }
        }
    }
}

/// The rows a placed frame's spans can touch in channel `c`: (first, last + 1), empty when none.
pub fn span_rows(s: &Spans) -> (usize, usize) {
    s.rows
        .iter()
        .filter(|r| r.0 <= r.1)
        .fold((usize::MAX, 0), |(a, b), r| (a.min(r.0 as usize), b.max(r.1 as usize + 1)))
}

#[cfg(test)]
/// `deposit_dots` as it was (one scattered write per sample) for the rows `r_lo` .. `r_lo + band.len() / w` of a map
/// `w` x `h`, held in `band`: the reference of its equality test and timing guard and of `acquire::fast_deposit`.
pub fn deposit_dots_band(band: &mut [u16], w: usize, r_lo: usize, h: usize, v: &[f32], m: &Map, wgt: u16) {
    if v.is_empty() || m.x_per_sample <= 0.0 {
        return;
    }
    let r_hi = (r_lo + band.len() / w).min(h);
    let k_of = |x: f64| m.ti + (x - m.x0) / m.x_per_sample;
    let first = |c: i64| (k_of(c as f64).ceil().max(0.0) as usize).min(v.len());
    let c0 = (((-m.ti) * m.x_per_sample + m.x0).floor() as i64).max(0);
    let c1 = ((((v.len() as f64 - m.ti) * m.x_per_sample + m.x0).ceil()) as i64).min(w as i64);
    let mut ka = first(c0);
    for c in c0..c1 {
        let kb = first(c + 1);
        for &x in &v[ka..kb.max(ka)] {
            let r = (x * m.y_per_volt + m.y0).round();
            // NaN fails both comparisons
            if r >= r_lo as f32 && r < r_hi as f32 {
                let i = (r as usize - r_lo) * w + c as usize;
                band[i] = band[i].saturating_add(wgt);
            }
        }
        ka = kb.max(ka);
    }
}

/// Max, min, sum and sum of squares of the finite samples of one channel of one frame: the voltage measurements of
/// the statistics (Max, Min, Pk-pk, Mean, RMS, Std dev) for every frame the fast path draws, not only the record.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fold {
    pub n: u32,
    pub min: f32,
    pub max: f32,
    pub sum: f64,
    pub sumsq: f64,
}

impl Fold {
    pub fn of(v: &[f32]) -> Fold {
        let (mut mn, mut mx) = (f32::INFINITY, f32::NEG_INFINITY);
        // four partial sums in f32 per block of 4096, added up in f64: vector registers, no loss over long records
        let (mut sum, mut sumsq, mut n) = (0.0f64, 0.0f64, 0u32);
        for blk in v.chunks(4096) {
            let (mut s, mut q) = ([0.0f32; 4], [0.0f32; 4]);
            for (j, &x) in blk.iter().enumerate() {
                if x.is_finite() {
                    mn = mn.min(x);
                    mx = mx.max(x);
                    s[j & 3] += x;
                    q[j & 3] += x * x;
                    n += 1;
                }
            }
            sum += s.iter().map(|&x| x as f64).sum::<f64>();
            sumsq += q.iter().map(|&x| x as f64).sum::<f64>();
        }
        Fold { n, min: mn, max: mx, sum, sumsq }
    }

    /// The value of measurement `k`, None for one it does not cover (or too few samples, as `measure::analyze`).
    pub fn get(&self, k: oos_dsp::measure::Meas) -> Option<f64> {
        use oos_dsp::measure::Meas;
        if self.n < 4 {
            return None;
        }
        let n = self.n as f64;
        let mean = self.sum / n;
        Some(match k {
            Meas::Vmax => self.max as f64,
            Meas::Vmin => self.min as f64,
            Meas::Vpp => self.max as f64 - self.min as f64,
            Meas::Vavg => mean,
            Meas::Vrms => (self.sumsq / n).sqrt(),
            Meas::StdDev | Meas::VrmsAc => (self.sumsq / n - mean * mean).max(0.0).sqrt(),
            _ => return None,
        })
    }

    /// Measurements `get` covers.
    pub fn covers(k: oos_dsp::measure::Meas) -> bool {
        use oos_dsp::measure::Meas;
        matches!(k, Meas::Vmax | Meas::Vmin | Meas::Vpp | Meas::Vavg | Meas::Vrms | Meas::StdDev | Meas::VrmsAc)
    }
}

/// Whole-map drawing straight from a frame's samples or read-out words (from the DHO804 fork, PR #7): the minimum
/// and maximum of a column through the board's kernel table (ADR 0083), the spans added column by column or in a
/// vectorised row sweep, dots in runs.
/// The live picture goes through the bands above (`spans`, `diff_span`, `fold_t`; dots `deposit_dots_t`,
/// `fold_dots_t`); these serve the min/max
/// compression, the frame statistics and the tests, and are the reference for both.
pub mod whole {
    use super::Map;
    use std::ops::Range;

    /// Adds `w` to every pixel of `map` (w x h, row-major) the trace covers: per column the span of its samples, joined
    /// to the last sample of the column before (so steep edges stay connected). Needs at least one sample per column
    /// (`x_per_sample <= 1`).
    ///
    /// The spans are worked out first (`spans`) and then added in one of two ways with the same result: column by column
    /// (one scattered read-modify-write per pixel, a row apart in memory) when the spans are short, or row by row over the
    /// rows the frame touches (a vectorised pass that adds `wgt` where the row lies in a column's span) when they are long:
    /// a noisy or fast signal at 100 samples per column covers tens of rows in every column, and the scattered writes
    /// were three quarters of the time. Returns the rows it added to (empty: none), for the drawers' dirty fold.
    /// The workers draw a frame's channels through `deposit_channels`, which is this for each; this is the tests' entry.
    #[cfg(test)]
    pub fn deposit(map: &mut [u16], w: usize, h: usize, v: &[f32], m: &Map, wgt: u16) -> Range<usize> {
        deposit_from(map, 0..w, h, v, m, wgt)
    }

    /// `deposit` straight from a frame's read-out words (`Codes`): the same picture, without the f32 copy of the channel.
    /// The reference of `deposit_lanes`' one walk (the drawing goes through `deposit_lanes_band`).
    #[cfg(test)]
    pub fn deposit_codes(map: &mut [u16], w: usize, h: usize, v: &Codes, m: &Map, wgt: u16) {
        deposit_from(map, 0..w, h, v, m, wgt);
    }

    /// The rows `rmin..=rmax` of what `spans` drew (`Used`), as a range; empty without it.
    fn rows_of(used: Option<Used>) -> Range<usize> {
        used.map_or(0..0, |(_, _, rmin, rmax, _)| rmin..rmax + 1)
    }

    /// Samples of a column below which `Samples::extremes` takes the portable reference `oos_dsp::kernels::min_max`
    /// instead of the board's kernel: the DHO's NEON kernel takes blocks of 16 and runs the reference's loop over the
    /// rest, so below a block it gives the same bits after setting up and reducing eight vector accumulators for
    /// nothing. At 1 us/div a column holds about three samples of a channel (issue #1201).
    const SHORT: usize = 16;

    /// The samples of one channel as `deposit` needs them: their number, the extremes of a range and one sample.
    pub trait Samples {
        fn len(&self) -> usize;
        /// (min, max) of samples `a..b` (`min_max`: NaN skipped; (inf, -inf) when none)
        fn extremes(&self, a: usize, b: usize) -> (f32, f32);
        fn at(&self, i: usize) -> f32;
    }

    impl Samples for [f32] {
        fn len(&self) -> usize {
            <[f32]>::len(self)
        }
        #[inline]
        fn extremes(&self, a: usize, b: usize) -> (f32, f32) {
            let s = &self[a..b];
            if s.len() < SHORT {
                oos_dsp::kernels::min_max(s)
            } else {
                min_max(s)
            }
        }
        #[inline]
        fn at(&self, i: usize) -> f32 {
            self[i]
        }
    }

    /// One channel of a read-out (16-bit little-endian words, `stride` words per group, this channel's at `word`) with the
    /// board's word-to-volt mapping. The mapping is monotone (a multiply by `scale` and a subtraction, each rounded
    /// monotonically), so the extremes of the volts are the volts of the extreme words: exact, without converting every word.
    pub struct Codes<'a> {
        pub bytes: &'a [u8],
        /// the same bytes as words when they are 2-byte aligned (the read-out buffers are): the vector loops
        pub words: Option<&'a [u16]>,
        pub stride: usize,
        pub word: usize,
        pub n: usize,
        pub affine: (f32, f32),
        pub volt: fn(u16, (f32, f32)) -> f32,
    }

    impl Codes<'_> {
        /// Word `i` of the channel.
        #[inline]
        pub fn code(&self, i: usize) -> u16 {
            let j = 2 * (i * self.stride + self.word);
            u16::from_le_bytes([self.bytes[j], self.bytes[j + 1]])
        }
    }

    impl Samples for Codes<'_> {
        fn len(&self) -> usize {
            self.n
        }
        #[inline]
        fn extremes(&self, a: usize, b: usize) -> (f32, f32) {
            if a >= b {
                return (f32::INFINITY, f32::NEG_INFINITY);
            }
            let (lo, hi) = match (self.words, self.stride) {
                (Some(w), s) => (kernels().word_extremes)(w, s, self.word, a, b),
                (None, 1) => code_extremes::<2>(&self.bytes[2 * a..2 * b], 0),
                (None, 2) => code_extremes::<4>(&self.bytes[4 * a..(4 * b).min(self.bytes.len())], self.word),
                (None, _) => code_extremes::<8>(&self.bytes[8 * a..(8 * b).min(self.bytes.len())], self.word),
            };
            let (x, y) = ((self.volt)(lo, self.affine), (self.volt)(hi, self.affine));
            // a negative scale turns the order around
            if x <= y {
                (x, y)
            } else {
                (y, x)
            }
        }
        #[inline]
        fn at(&self, i: usize) -> f32 {
            (self.volt)(self.code(i), self.affine)
        }
    }

    /// Smallest and largest word `k` of every group of `G` bytes in `b` (the groups of one range of samples; the last
    /// group may be short when its word is still inside).
    #[inline]
    fn code_extremes<const G: usize>(b: &[u8], k: usize) -> (u16, u16) {
        let (mut lo, mut hi) = (u16::MAX, u16::MIN);
        let (groups, r) = b.as_chunks::<G>();
        for g in groups {
            let x = u16::from_le_bytes([g[2 * k], g[2 * k + 1]]);
            lo = lo.min(x);
            hi = hi.max(x);
        }
        if r.len() >= 2 * k + 2 {
            let x = u16::from_le_bytes([r[2 * k], r[2 * k + 1]]);
            lo = lo.min(x);
            hi = hi.max(x);
        }
        (lo, hi)
    }

    /// `deposit` of the global columns `cols` into `map`, a band of them (`cols.len()` wide, `h` high); the rows it
    /// added to.
    fn deposit_from<S: Samples + ?Sized>(
        map: &mut [u16],
        cols: Range<usize>,
        h: usize,
        v: &S,
        m: &Map,
        wgt: u16,
    ) -> Range<usize> {
        SPANS.with(|sp| {
            let sp = &mut *sp.borrow_mut();
            let used = spans(v, m, cols.clone(), h, sp);
            if let Some(used) = used {
                add_spans(map, cols.start, cols.len(), sp, used, wgt);
            }
            rows_of(used)
        })
    }

    /// `deposit` of each channel `chans` holds (its samples and mapping, by index) into `maps` of the same index; the
    /// rows each added to. The channels of one frame on one screen share their count of samples and the horizontal
    /// mapping (`ti`, `x_per_sample`, `x0`); there the first sample of each column (`Map::column_edge`, a division each)
    /// is worked out once for all of them instead of once a channel. The same pictures as `deposit` of each channel.
    pub fn deposit_channels(
        maps: &mut [Vec<u16>],
        w: usize,
        h: usize,
        chans: &[Option<(&[f32], Map)>; crate::model::NCH],
        wgt: u16,
    ) -> LaneRows {
        let mut rows: LaneRows = Default::default();
        let mut on = chans.iter().flatten();
        let shared = on.next().filter(|(v, m)| {
            let same =
                |(u, n): &(&[f32], Map)| (u.len(), n.ti, n.x_per_sample, n.x0) == (v.len(), m.ti, m.x_per_sample, m.x0);
            on.clone().next().is_some() && on.all(same)
        });
        // the columns the channels reach and the first sample of each, up to and including the last one's end
        let reached = shared.and_then(|(v, m)| {
            let r = m.reached(v.len(), 0..w).filter(|r| !r.is_empty() && m.x_per_sample > 0.0 && h > 0)?;
            Some((r, *m, v.len()))
        });
        EDGES.with(|e| {
            let e = &mut *e.borrow_mut();
            e.clear();
            if let Some((r, m, n)) = &reached {
                e.extend((r.start..=r.end).map(|c| m.column_edge(c, *n)));
            }
            for ((map, ch), r) in maps.iter_mut().zip(chans).zip(rows.iter_mut()) {
                let Some((v, m)) = ch else { continue };
                *r = match &reached {
                    Some((cols, ..)) => SPANS.with(|sp| {
                        let sp = &mut *sp.borrow_mut();
                        let used = spans_with(*v, m, 0..w, h, sp, |c| e[c - cols.start]);
                        if let Some(used) = used {
                            add_spans(map, 0, w, sp, used, wgt);
                        }
                        rows_of(used)
                    }),
                    None => deposit_from(map, 0..w, h, *v, m, wgt),
                };
            }
        });
        rows
    }

    /// One channel of a read-out for `deposit_lanes`: its words (`codes`) and where it lands (`map`).
    pub struct Lane<'a> {
        pub codes: Codes<'a>,
        pub map: Map,
    }

    /// Most words per group `deposit_lanes` reads in one pass.
    const LANES_MAX: usize = 8;

    /// What `spans` drew: columns `c0..c1`, rows `rmin..=rmax`, and the pixels.
    type Used = (usize, usize, usize, usize, usize);

    /// `deposit_codes` of every channel `lanes` holds (by index, into `maps` of the same index) in one walk over the
    /// read-out: per column the extremes of every word of its groups at once (the kernel `lane_extremes`), so the groups
    /// are read once for all channels instead of once per channel. The same pictures as `deposit_codes` of each channel
    /// (and so as `deposit` of the decoded channel). The channels of one walk share the words, the stride, their count
    /// of samples and the horizontal mapping (`ti`, `x_per_sample`, `x0`: one frame on one screen); where they do not,
    /// the words are not aligned (`Codes::words`), a lane's word lies outside its group or one channel is drawn alone,
    /// each channel takes its own `deposit_codes`.
    pub fn deposit_lanes(maps: &mut [Vec<u16>], w: usize, h: usize, lanes: &[Option<Lane>], wgt: u16) -> LaneRows {
        deposit_lanes_band(maps, 0..w, h, lanes, wgt)
    }

    /// The rows `deposit_lanes` added to in each map, by index (empty: none): at most `NCH` maps.
    pub type LaneRows = [Range<usize>; crate::model::NCH];

    /// `deposit_lanes` of the global columns `cols` only, into `maps` that hold that band (`cols.len()` wide, `h`
    /// high; draw-pipeline plan, step 6): the sample boundaries, joins and rows of the whole picture in those columns,
    /// so bands that partition the width put together are `deposit_lanes` over it, pixel for pixel. A lane's mapping
    /// stays the whole picture's (`x0` not shifted by the band: a shifted projection rounds its boundaries on its own).
    pub fn deposit_lanes_band(
        maps: &mut [Vec<u16>],
        cols: Range<usize>,
        h: usize,
        lanes: &[Option<Lane>],
        wgt: u16,
    ) -> LaneRows {
        debug_assert!(lanes.len() <= crate::model::NCH, "the rows of at most NCH maps are returned");
        let mut rows: LaneRows = Default::default();
        let mut on = lanes.iter().flatten();
        let first = on.next();
        let shared = first.and_then(|f| {
            let (c, m) = (&f.codes, &f.map);
            let words = c.words?;
            let same = |l: &Lane| {
                let (d, n) = (&l.codes, &l.map);
                d.words.is_some_and(|x| std::ptr::eq(x, words))
                    && d.word < c.stride
                    && (d.stride, d.n, n.ti, n.x_per_sample, n.x0) == (c.stride, c.n, m.ti, m.x_per_sample, m.x0)
            };
            // every lane's word inside its group: the walk reads `lo[word]` of the group's extremes
            let whole =
                lanes.len() <= LANES_MAX && c.stride <= LANES_MAX && c.word < c.stride && words.len() == c.n * c.stride;
            // one channel alone reads its own words as fast without the other lanes
            let two = on.clone().next().is_some();
            (whole && two && on.all(same)).then_some(words)
        });
        let Some(words) = shared else {
            for ((map, l), r) in maps.iter_mut().zip(lanes).zip(rows.iter_mut()) {
                if let Some(l) = l {
                    *r = deposit_from(map, cols.clone(), h, &l.codes, &l.map, wgt);
                }
            }
            return rows;
        };
        LANES.with(|sp| {
            let sp = &mut *sp.borrow_mut();
            sp.resize_with(lanes.len(), Spans::default);
            let mut used = [None; LANES_MAX];
            lane_spans(words, lanes, cols.clone(), h, sp, &mut used);
            for ((((map, l), sp), used), r) in maps.iter_mut().zip(lanes).zip(sp.iter()).zip(used).zip(rows.iter_mut())
            {
                if let (Some(_), Some(used)) = (l, used) {
                    add_spans(map, cols.start, cols.len(), sp, used, wgt);
                    *r = rows_of(Some(used));
                }
            }
        });
        rows
    }

    /// The spans of `deposit_lanes_band` (each lane's as `spans` works them out of its `Codes`) into `sp`, by lane
    /// index and global column, and for each lane drawn its columns, rows and pixels in `used`.
    fn lane_spans(
        words: &[u16],
        lanes: &[Option<Lane>],
        cols: Range<usize>,
        h: usize,
        sp: &mut [Spans],
        used: &mut [Option<Used>; LANES_MAX],
    ) {
        let Some(f) = lanes.iter().flatten().next() else { return };
        let (n, stride, m) = (f.codes.n, f.codes.stride, &f.map);
        if n == 0 || m.x_per_sample <= 0.0 || cols.is_empty() || h == 0 {
            return;
        }
        // the column walk of `spans`, once for all lanes
        let first = |c: usize| m.column_edge(c, n);
        let Some(Range { start: c0, end: c1 }) = m.reached(n, cols.clone()).filter(|r| !r.is_empty()) else {
            return;
        };
        for (s, l) in sp.iter_mut().zip(lanes) {
            if l.is_some() && s.lo.len() < cols.end {
                s.lo.resize(cols.end, i16::MAX);
                s.hi.resize(cols.end, i16::MIN);
            }
        }
        let hh = h as i32;
        let mut acc = [(usize::MAX, 0usize, 0usize); LANES_MAX];
        let (mut lo, mut hi) = ([0u16; LANES_MAX], [0u16; LANES_MAX]);
        let extremes = kernels().lane_extremes;
        let mut ka = first(c0);
        for cu in c0..c1 {
            for (s, l) in sp.iter_mut().zip(lanes) {
                if l.is_some() {
                    (s.lo[cu], s.hi[cu]) = (i16::MAX, i16::MIN);
                }
            }
            let kb = first(cu + 1);
            if kb <= ka {
                continue;
            }
            extremes(words, stride, ka, kb, &mut lo, &mut hi);
            for ((s, l), a) in sp.iter_mut().zip(lanes).zip(acc.iter_mut()) {
                let Some(l) = l else { continue };
                let v = &l.codes;
                let (x, y) = ((v.volt)(lo[v.word], v.affine), (v.volt)(hi[v.word], v.affine));
                // a negative scale turns the order around (`Codes::extremes`)
                let (mut mn, mut mx) = if x <= y { (x, y) } else { (y, x) };
                if ka > 0 {
                    let j = v.at(ka - 1);
                    if j.is_finite() {
                        mn = mn.min(j);
                        mx = mx.max(j);
                    }
                }
                if let Some((r0, r1)) = span_rows(mn, mx, &l.map, hh) {
                    (s.lo[cu], s.hi[cu]) = (r0 as i16, r1 as i16);
                    *a = (a.0.min(r0 as usize), a.1.max(r1 as usize), a.2 + (r1 - r0 + 1) as usize);
                }
            }
            ka = kb;
        }
        for ((u, l), &(rmin, rmax, pixels)) in used.iter_mut().zip(lanes).zip(&acc) {
            *u = (l.is_some() && pixels > 0).then_some((c0, c1, rmin, rmax, pixels));
        }
    }

    /// The rows `deposit` covers in a column whose samples (with the join) lie in `mn..=mx` volts, under the vertical
    /// mapping of `m` on a map `hh` rows high; None when none.
    #[inline]
    fn span_rows(mn: f32, mx: f32, m: &Map, hh: i32) -> Option<(i32, i32)> {
        if !(mn <= mx) {
            return None;
        }
        let (ya, yb) = (mn * m.y_per_volt + m.y0, mx * m.y_per_volt + m.y0);
        let r0 = (ya.min(yb).round() as i32).max(0);
        let r1 = (ya.max(yb).round() as i32).min(hh - 1);
        (r0 <= r1).then_some((r0, r1))
    }

    /// The spans `sp` (`spans`: global columns `c0..c1`, rows `rmin..=rmax`, `pixels` of them) added at `wgt` to `map`,
    /// the band of `w` columns from global column `lo_col` on.
    fn add_spans(map: &mut [u16], lo_col: usize, w: usize, sp: &Spans, used: Used, wgt: u16) {
        let (c0, c1, rmin, rmax, pixels) = used;
        let (lo, hi) = (&sp.lo[..], &sp.hi[..]);
        let (b0, b1) = (c0 - lo_col, c1 - lo_col);
        if pixels > sweep_cost(rmax - rmin + 1, c1 - c0) {
            for r in rmin..=rmax {
                let row = &mut map[r * w + b0..r * w + b1];
                let r = r as i16;
                for ((px, &a), &b) in row.iter_mut().zip(&lo[c0..c1]).zip(&hi[c0..c1]) {
                    // wgt where a <= r <= b, else 0: no branch per pixel
                    let inside = ((a <= r) & (r <= b)) as u16;
                    *px = px.saturating_add(wgt & 0u16.wrapping_sub(inside));
                }
            }
        } else {
            for c in c0..c1 {
                let (a, b) = (lo[c], hi[c]);
                let mut i = a.max(0) as usize * w + c - lo_col;
                for _ in a..=b {
                    map[i] = map[i].saturating_add(wgt);
                    i += w;
                }
            }
        }
    }

    /// Per global column the rows of `deposit` (`lo`..=`hi`, empty when lo > hi), kept per thread so a frame allocates
    /// nothing.
    #[derive(Default)]
    pub struct Spans {
        lo: Vec<i16>,
        hi: Vec<i16>,
    }

    thread_local! {
        static SPANS: std::cell::RefCell<Spans> = std::cell::RefCell::new(Spans::default());
        /// the spans of `deposit_lanes`, one set per lane
        static LANES: std::cell::RefCell<Vec<Spans>> = const { std::cell::RefCell::new(Vec::new()) };
        /// the first sample of each column of `deposit_channels`
        static EDGES: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Scattered pixel writes the row sweep of `rows` x `cols` pixels is worth: about one scattered read-modify-write per
    /// eight pixels of the sweep (eight u16 lanes per vector step, a compare and an add each). Only the speed depends on it.
    fn sweep_cost(rows: usize, cols: usize) -> usize {
        rows * cols / 8
    }

    /// The spans of `deposit` in the global columns `cols` into `sp`: columns `c0..c1`, the rows used (`rmin..=rmax`)
    /// and the pixel count; None when nothing is drawn.
    fn spans<S: Samples + ?Sized>(v: &S, m: &Map, cols: Range<usize>, h: usize, sp: &mut Spans) -> Option<Used> {
        // first sample of column c in global columns (`column_edge`); per column one min/max over a slice (no
        // per-sample screen math)
        spans_with(v, m, cols, h, sp, |c| m.column_edge(c, v.len()))
    }

    /// `spans` with the first sample of each global column from `first` (`Map::column_edge` of `v`'s count, for every
    /// column from the first reached up to and including the last reached's end).
    #[inline]
    fn spans_with<S: Samples + ?Sized>(
        v: &S,
        m: &Map,
        cols: Range<usize>,
        h: usize,
        sp: &mut Spans,
        first: impl Fn(usize) -> usize,
    ) -> Option<Used> {
        if v.len() == 0 || m.x_per_sample <= 0.0 || cols.is_empty() || h == 0 {
            return None;
        }
        let Range { start: c0, end: c1 } = m.reached(v.len(), cols.clone()).filter(|r| !r.is_empty())?;
        if sp.lo.len() < cols.end {
            sp.lo.resize(cols.end, i16::MAX);
            sp.hi.resize(cols.end, i16::MIN);
        }
        let hh = h as i32;
        let (mut rmin, mut rmax, mut pixels) = (usize::MAX, 0usize, 0usize);
        let mut ka = first(c0);
        for c in c0..c1 {
            let (lo, hi) = (&mut sp.lo[c], &mut sp.hi[c]);
            (*lo, *hi) = (i16::MAX, i16::MIN);
            let kb = first(c + 1);
            if kb <= ka {
                continue;
            }
            let (mut mn, mut mx) = v.extremes(ka, kb);
            // the join to the previous column's last sample
            if ka > 0 {
                let j = v.at(ka - 1);
                if j.is_finite() {
                    mn = mn.min(j);
                    mx = mx.max(j);
                }
            }
            ka = kb;
            let Some((r0, r1)) = span_rows(mn, mx, m, hh) else { continue };
            (*lo, *hi) = (r0 as i16, r1 as i16);
            rmin = rmin.min(r0 as usize);
            rmax = rmax.max(r1 as usize);
            pixels += (r1 - r0 + 1) as usize;
        }
        (pixels > 0).then_some((c0, c1, rmin, rmax, pixels))
    }

    /// `deposit` as it was before the span pass (one scattered write per pixel, one compare chain per sample): the
    /// reference of the equality test and of the timing guard.
    #[cfg(test)]
    pub fn deposit_reference(map: &mut [u16], w: usize, h: usize, v: &[f32], m: &Map, wgt: u16) {
        if v.is_empty() || m.x_per_sample <= 0.0 {
            return;
        }
        let k_of = |x: f64| m.ti + (x - m.x0) / m.x_per_sample;
        let first = |c: i64| (k_of(c as f64).ceil().max(0.0) as usize).min(v.len());
        let c0 = (((-m.ti) * m.x_per_sample + m.x0).floor() as i64).max(0);
        let c1 = ((((v.len() as f64 - m.ti) * m.x_per_sample + m.x0).ceil()) as i64).min(w as i64);
        let hh = h as i32;
        let mut ka = first(c0);
        for c in c0..c1 {
            let kb = first(c + 1);
            if kb <= ka {
                continue;
            }
            let (mut mn, mut mx) = oos_dsp::kernels::min_max(&v[ka..kb]);
            if ka > 0 && v[ka - 1].is_finite() {
                mn = mn.min(v[ka - 1]);
                mx = mx.max(v[ka - 1]);
            }
            ka = kb;
            if !(mn <= mx) {
                continue;
            }
            let (ya, yb) = (mn * m.y_per_volt + m.y0, mx * m.y_per_volt + m.y0);
            let r0 = (ya.min(yb).round() as i32).max(0);
            let r1 = (ya.max(yb).round() as i32).min(hh - 1);
            let mut i = r0.max(0) as usize * w + c as usize;
            for _ in r0..=r1 {
                map[i] = map[i].saturating_add(wgt);
                i += w;
            }
        }
    }

    /// Minimum and maximum of `s`, NaN skipped; (inf, -inf) when empty or all NaN. The board's kernel
    /// (`oos_dsp::kernels::min_max` is its reference).
    #[inline]
    pub fn min_max(s: &[f32]) -> (f32, f32) {
        (kernels().min_max)(s)
    }

    /// The kernels of this build's board (ADR 0083).
    #[inline]
    fn kernels() -> &'static oos_dsp::kernels::Kernels {
        use crate::board::Board;
        crate::board::board().kernels()
    }

    /// Dots display (`Model::dots`): every sample as one pixel, no spans and no joins; the brightness of a column follows
    /// where its samples dwell. Same mapping and column walk as `deposit`.
    ///
    /// Where samples repeat the row before (flat or slow parts), one add per sample makes a chain of read-modify-writes on
    /// one pixel, each waiting for the last; there each run of samples on one row adds `run x wgt` at once (saturating as
    /// the single adds did: min(pixel + run x wgt, 65535)). On fast or noisy parts the run test would mispredict, so one
    /// add per sample stays. Which of the two a column takes follows how many samples of the column before repeated their
    /// row (signals change slowly from column to column); both give the same picture.
    pub fn deposit_dots(map: &mut [u16], w: usize, h: usize, v: &[f32], m: &Map, wgt: u16) {
        let mut runs = false;
        dots_walk(0..w, v.len(), m, |c, a, b| dots_column(map, (w, h), c, &v[a..b], m, wgt, &mut runs));
    }

    /// The row of a sample of `deposit_dots` on a map `h` high, None off the map (NaN fails both comparisons).
    #[inline]
    fn sample_row(m: &Map, h: usize) -> impl Fn(f32) -> Option<usize> + '_ {
        let hf = h as f32;
        move |x: f32| {
            let r = (x * m.y_per_volt + m.y0).round();
            (r >= 0.0 && r < hf).then_some(r as usize)
        }
    }

    /// `deposit_dots` straight from a frame's read-out words (`Codes`, step 7 of the draw pipeline plan): the row of each
    /// code is looked up in a table of the rows of all 65,536 codes under the channel's scale and vertical mapping
    /// (`row_table`), so a sample costs one load instead of its decode, a store and a load of the f32 copy and the
    /// projection. The same picture as `deposit_dots` of the decoded channel, and as the portable reference
    /// `oos_dsp::columns::deposit_dots` (ADR 0083). The columns, the runs and the single adds are those of
    /// `deposit_dots`. A map higher than a row of the table holds takes the rows sample by sample.
    pub fn deposit_dots_codes(map: &mut [u16], w: usize, h: usize, v: &Codes, m: &Map, wgt: u16) {
        deposit_dots_codes_band(map, 0..w, h, v, m, wgt)
    }

    /// `deposit_dots_codes` of the global columns `cols` only, into `map` that holds that band (`cols.len()` wide,
    /// `h` high; draw-pipeline plan, step 7 into the bands of step 6): a column takes the samples it takes on the whole
    /// picture, so bands that partition the width put together are `deposit_dots_codes` over it, pixel for pixel. The
    /// runs only choose how a column's adds are made (saturating either way), so a band starting with the other
    /// choice draws the same pixels.
    pub fn deposit_dots_codes_band(map: &mut [u16], cols: Range<usize>, h: usize, v: &Codes, m: &Map, wgt: u16) {
        let (lo, w) = (cols.start, cols.len());
        if h >= OFF as usize {
            let row = sample_row(m, h);
            dots_walk(cols.clone(), v.n, m, |c, a, b| single_dots(map, w, c - lo, (a..b).map(|i| row(v.at(i))), wgt));
            return;
        }
        ROWS.with(|t| {
            let mut t = t.borrow_mut();
            let rows = row_table(&mut t, v, m, h);
            let mut runs = false;
            let lane = |a: usize, b: usize| v.words.map(|x| &x[a * v.stride + v.word..=(b - 1) * v.stride + v.word]);
            match (v.words.is_some(), v.stride) {
                (true, 1) => dots_walk(cols.clone(), v.n, m, |c, a, b| {
                    lane_dots::<1>(map, w, c - lo, lane(a, b), rows, wgt, &mut runs)
                }),
                (true, 2) => dots_walk(cols.clone(), v.n, m, |c, a, b| {
                    lane_dots::<2>(map, w, c - lo, lane(a, b), rows, wgt, &mut runs)
                }),
                (true, 3) => dots_walk(cols.clone(), v.n, m, |c, a, b| {
                    lane_dots::<3>(map, w, c - lo, lane(a, b), rows, wgt, &mut runs)
                }),
                (true, 4) => dots_walk(cols.clone(), v.n, m, |c, a, b| {
                    lane_dots::<4>(map, w, c - lo, lane(a, b), rows, wgt, &mut runs)
                }),
                _ => {
                    let row = |k: u16| (rows[k as usize] != OFF).then_some(rows[k as usize] as usize);
                    dots_walk(cols.clone(), v.n, m, |c, a, b| {
                        single_dots(map, w, c - lo, (a..b).map(|i| row(v.code(i))), wgt)
                    })
                }
            }
        });
    }

    /// The dots of one column of `deposit_dots_codes`: the lane's words `s` of the column (from its first sample's word
    /// to its last's, `S` words a group), their rows in `rows` (`row_table`), in runs or one add per sample as
    /// `dots_column` adds them (`runs`: in this column, out the next).
    #[inline]
    fn lane_dots<const S: usize>(
        map: &mut [u16],
        w: usize,
        c: usize,
        s: Option<&[u16]>,
        rows: &[u16; 1 << 16],
        wgt: u16,
        runs: &mut bool,
    ) {
        let Some(s) = s else { return };
        // every group starts with the lane's word; the last sample stands alone
        let (groups, last) = s.as_chunks::<S>();
        let len = groups.len() + last.len().min(1);
        let mut repeats = 0usize;
        if *runs {
            let (mut r0, mut n) = (OFF, 0u32);
            let mut step = |r: u16| {
                if r == r0 {
                    n += 1;
                    repeats += 1;
                    return;
                }
                if r0 != OFF {
                    let i = r0 as usize * w + c;
                    map[i] = (map[i] as u32 + n * wgt as u32).min(u16::MAX as u32) as u16;
                }
                (r0, n) = (r, 1);
            };
            for g in groups {
                step(rows[g[0] as usize]);
            }
            if let Some(&k) = last.first() {
                step(rows[k as usize]);
            }
            if r0 != OFF {
                let i = r0 as usize * w + c;
                map[i] = (map[i] as u32 + n * wgt as u32).min(u16::MAX as u32) as u16;
            }
            *runs = 2 * repeats > len;
        } else {
            let mut add = |r: u16| {
                if r != OFF {
                    let i = r as usize * w + c;
                    map[i] = map[i].saturating_add(wgt);
                }
            };
            // the repeats of the first `PROBE` samples decide the next column (as in `dots_column`)
            let (head, tail) = groups.split_at(groups.len().min(PROBE));
            let mut prev = OFF;
            for g in head {
                let r = rows[g[0] as usize];
                repeats += (r == prev) as usize;
                prev = r;
                add(r);
            }
            for g in tail {
                add(rows[g[0] as usize]);
            }
            if let Some(&k) = last.first() {
                add(rows[k as usize]);
            }
            *runs = 2 * repeats > head.len();
        }
    }

    /// One add per sample of the rows `rows` of column `c` (None off the map): `deposit_dots_codes` where its words are
    /// not aligned, the stride is not one of a read-out's or the map is higher than a row of the table holds.
    fn single_dots(map: &mut [u16], w: usize, c: usize, rows: impl Iterator<Item = Option<usize>>, wgt: u16) {
        for r in rows.flatten() {
            let i = r * w + c;
            map[i] = map[i].saturating_add(wgt);
        }
    }

    /// A code off the map in a row table (`row_table`).
    const OFF: u16 = u16::MAX;

    /// Row tables a thread keeps (`row_table`): one per channel and picture of a view (the main picture and the zoom,
    /// which has its own height), 128 KiB each: 1 MiB a thread for four channels with the zoom on.
    const ROW_TABLES: usize = 2 * crate::model::NCH;

    /// The rows of every code under one scale and vertical mapping (`key`: the board's `volt`, `Codes::affine`,
    /// `Map::y_per_volt`, `Map::y0`, the map's height).
    struct RowTable {
        key: (usize, [u32; 4], usize),
        rows: Box<[u16; 1 << 16]>,
    }

    thread_local! {
        /// the row tables of `deposit_dots_codes`, the one used last first
        static ROWS: std::cell::RefCell<Vec<RowTable>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// The row of every code of channel `v` on a map `h` high under `m` (`OFF`: off the map), as `deposit_dots` puts
    /// the decoded sample: `round(volt(code) * y_per_volt + y0)`. Kept per thread for the last `ROW_TABLES` channels
    /// and views; a new one is built once. The board's mapping is monotone (`Codes`), and so is the row of a code:
    /// where two codes take one row (or both fall off the map on one side), so do the codes between them, and the
    /// table is filled by halving the code range (about 2 x 17 evaluations a row instead of 65,536). Without a finite
    /// scale or mapping every code is evaluated.
    fn row_table<'a>(tables: &'a mut Vec<RowTable>, v: &Codes, m: &Map, h: usize) -> &'a [u16; 1 << 16] {
        let key = (v.volt as usize, [v.affine.0, v.affine.1, m.y_per_volt, m.y0].map(f32::to_bits), h);
        if let Some(i) = tables.iter().position(|t| t.key == key) {
            tables[..=i].rotate_right(1);
        } else {
            let mut rows = if tables.len() >= ROW_TABLES { tables.pop().map(|t| t.rows) } else { None }
                .unwrap_or_else(|| vec![0; 1 << 16].into_boxed_slice().try_into().expect("65,536 rows"));
            // the side of the map a row falls off: -1 above row 0, h below the last (and NaN)
            let class = |k: u16| -> i32 {
                let r = ((v.volt)(k, v.affine) * m.y_per_volt + m.y0).round();
                if r >= 0.0 && r < h as f32 {
                    r as i32
                } else if r < 0.0 {
                    -1
                } else {
                    h as i32
                }
            };
            let finite = [v.affine.0, v.affine.1, m.y_per_volt, m.y0].iter().all(|x| x.is_finite());
            if finite {
                let (a, b) = (class(0), class(u16::MAX));
                fill_rows(&mut rows[..], (0, u16::MAX), (a, b), &class, h);
            } else {
                for (k, r) in rows.iter_mut().enumerate() {
                    *r = row_of(class(k as u16), h);
                }
            }
            tables.insert(0, RowTable { key, rows });
        }
        &tables[0].rows
    }

    /// The table entry of a row class (`row_table`).
    #[inline]
    fn row_of(class: i32, h: usize) -> u16 {
        if (0..h as i32).contains(&class) {
            class as u16
        } else {
            OFF
        }
    }

    /// The rows of codes `lo..=hi` (their classes `ca` and `cb`) into `rows`, halving the range until both ends take
    /// one row.
    fn fill_rows(rows: &mut [u16], (lo, hi): (u16, u16), (ca, cb): (i32, i32), class: &impl Fn(u16) -> i32, h: usize) {
        if ca == cb {
            rows[lo as usize..=hi as usize].fill(row_of(ca, h));
        } else if hi - lo <= 1 {
            rows[lo as usize] = row_of(ca, h);
            rows[hi as usize] = row_of(cb, h);
        } else {
            let mid = lo + (hi - lo) / 2;
            let cm = class(mid);
            fill_rows(rows, (lo, mid), (ca, cm), class, h);
            fill_rows(rows, (mid, hi), (cm, cb), class, h);
        }
    }

    /// The column walk of `deposit_dots` over `n` samples in the global columns `cols`: `col(c, a, b)` for each column
    /// c there with samples a..b. A column's samples are found from its own edge, so they do not depend on `cols`.
    fn dots_walk(cols: Range<usize>, n: usize, m: &Map, mut col: impl FnMut(usize, usize, usize)) {
        if n == 0 || m.x_per_sample <= 0.0 {
            return;
        }
        let k_of = |x: f64| m.ti + (x - m.x0) / m.x_per_sample;
        let first = |c: i64| (k_of(c as f64).ceil().max(0.0) as usize).min(n);
        let c0 = (((-m.ti) * m.x_per_sample + m.x0).floor() as i64).max(cols.start as i64);
        let c1 = ((((n as f64 - m.ti) * m.x_per_sample + m.x0).ceil()) as i64).min(cols.end as i64);
        let mut ka = first(c0);
        for c in c0..c1 {
            let kb = first(c + 1).max(ka);
            if kb > ka {
                col(c as usize, ka, kb);
            }
            ka = kb;
        }
    }

    /// The dots of column `c` (samples `s`); `runs`: add in runs (in: this column, out: the next).
    #[inline]
    fn dots_column(map: &mut [u16], (w, h): (usize, usize), c: usize, s: &[f32], m: &Map, wgt: u16, runs: &mut bool) {
        let hf = h as f32;
        // the row of a sample, None off the map (NaN fails both comparisons)
        let row = |x: f32| {
            let r = (x * m.y_per_volt + m.y0).round();
            (r >= 0.0 && r < hf).then_some(r as usize)
        };
        let mut repeats = 0usize;
        if *runs {
            let mut run: (Option<usize>, u32) = (None, 0);
            for &x in s {
                let r = row(x);
                if r == run.0 {
                    run.1 += 1;
                    repeats += 1;
                    continue;
                }
                if let Some(r0) = run.0 {
                    let i = r0 * w + c;
                    map[i] = (map[i] as u32 + run.1 * wgt as u32).min(u16::MAX as u32) as u16;
                }
                run = (r, 1);
            }
            if let Some(r0) = run.0 {
                let i = r0 * w + c;
                map[i] = (map[i] as u32 + run.1 * wgt as u32).min(u16::MAX as u32) as u16;
            }
            *runs = 2 * repeats > s.len();
        } else {
            // the repeats of the first `PROBE` samples decide the next column (counting all cost more than it saved)
            let (head, tail) = s.split_at(s.len().min(PROBE));
            let mut prev = None;
            for &x in head {
                let r = row(x);
                repeats += (r == prev) as usize;
                prev = r;
                if let Some(r) = r {
                    let i = r * w + c;
                    map[i] = map[i].saturating_add(wgt);
                }
            }
            for &x in tail {
                if let Some(r) = row(x) {
                    let i = r * w + c;
                    map[i] = map[i].saturating_add(wgt);
                }
            }
            *runs = 2 * repeats > head.len();
        }
    }

    /// Samples of a column whose row repeats decide whether the next column adds in runs (`dots_column`).
    const PROBE: usize = 32;

    #[cfg(test)]
    mod tests {
        use super::*;

        // Break it catches: the renderer and the portable column pass disagree on the bounds of any column.
        #[test]
        fn code_spans_match_the_portable_reference() {
            fn volts(code: u16, (scale, offset): (f32, f32)) -> f32 {
                (f32::from(code) - 32768.0) * scale - offset
            }

            // Word kernels cover all four strides. The byte adapter supports 2-, 4- and 8-byte groups.
            for stride in 1..=4 {
                for groups in [0, 1, 7, 8, 9, 17, 65] {
                    let words: Vec<u16> = (0..groups * stride)
                        .map(|i| match i % 11 {
                            0 => 0,
                            1 => u16::MAX,
                            _ => (i as u16).wrapping_mul(12347),
                        })
                        .collect();
                    let bytes: Vec<u8> = words.iter().flat_map(|code| code.to_le_bytes()).collect();
                    for tail in 0..stride {
                        let len = words.len().saturating_sub(tail);
                        for lane in 0..stride {
                            for view in [Some(&words[..len]), None] {
                                if view.is_none() && stride == 3 {
                                    continue;
                                }
                                let codes = Codes {
                                    bytes: &bytes[..2 * len],
                                    words: view,
                                    stride,
                                    word: lane,
                                    n: len.saturating_sub(lane).div_ceil(stride),
                                    affine: (1.0 / 8192.0, 0.125),
                                    volt: volts,
                                };
                                compare_code_spans(codes, &words[..len]);
                            }
                        }
                    }
                }
            }
        }

        // Break it catches (`deposit_lanes`, step 4): a channel of the one walk over the groups drawn otherwise than
        // `deposit_codes` draws it alone: another word of the group, the join or a negative scale lost, a column of one
        // channel's projection taken for another's, a channel not asked for drawn, or the walk taken where the channels
        // do not share their words, count or horizontal mapping (unaligned words, a short last group, two frames).
        #[test]
        fn one_walk_draws_every_channel_as_it_draws_alone() {
            fn volts(code: u16, (scale, offset): (f32, f32)) -> f32 {
                (f32::from(code) - 32768.0) * scale - offset
            }
            let (w, h) = (97usize, 60usize);
            let mut cases = 0;
            for stride in 1..=4 {
                for groups in [0, 1, 7, 8, 9, 17, 65, 1000, 12_345] {
                    let words: Vec<u16> = (0..groups * stride)
                        .map(|i| {
                            let (g, k) = (i / stride, i % stride);
                            let s = ((g as f32 / (40.0 + 30.0 * k as f32)).sin() * 9000.0) as i32;
                            match (i * 7919) % 211 {
                                0 => 0,
                                1 => u16::MAX,
                                r => (32768 + s + (r as i32 - 105) * 20) as u16,
                            }
                        })
                        .collect();
                    let bytes: Vec<u8> = words.iter().flat_map(|code| code.to_le_bytes()).collect();
                    for (ti, xps, x0) in [
                        (groups as f64 / 2.0, 0.8 * w as f64 / groups.max(1) as f64, 48.0),
                        (3.3, 0.37, 2.0),
                        (0.0, 0.05, -5.0),
                    ] {
                        for (aligned, short, skew) in
                            [(true, false, false), (false, false, false), (true, true, false), (true, false, true)]
                        {
                            // the byte adapter has no 6-byte groups (`code_spans_match_the_portable_reference`)
                            if !aligned && stride == 3 {
                                continue;
                            }
                            let len = if short { words.len().saturating_sub(1) } else { words.len() };
                            let lane = |k: usize| {
                                let n = len.saturating_sub(k).div_ceil(stride);
                                let codes = Codes {
                                    bytes: &bytes[..2 * len],
                                    words: aligned.then_some(&words[..len]),
                                    stride,
                                    word: k,
                                    n,
                                    affine: (
                                        [1.0 / 8192.0, -1.0 / 6000.0, 1.0 / 30_000.0, -1.0 / 8192.0][k],
                                        0.1 * k as f32,
                                    ),
                                    volt: volts,
                                };
                                let ti = if skew && k == 1 { ti + 0.5 } else { ti };
                                let map = Map {
                                    ti,
                                    x_per_sample: xps,
                                    x0,
                                    y_per_volt: [-8.0, 6.0, -30.0, 9.0][k],
                                    y0: 30.0 + k as f32,
                                };
                                Lane { codes, map }
                            };
                            // every channel, and every other one
                            for ask in [[true; 4], [true, false, true, false], [false, true, false, true]] {
                                let lanes: [Option<Lane>; 4] =
                                    std::array::from_fn(|k| (k < stride && ask[k]).then(|| lane(k)));
                                let pre = |k: usize| vec![(k as u16 + 1) * 1000; w * h];
                                let mut got: [Vec<u16>; 4] = std::array::from_fn(pre);
                                let mut want: [Vec<u16>; 4] = std::array::from_fn(pre);
                                deposit_lanes(&mut got, w, h, &lanes, 24);
                                for (map, l) in want.iter_mut().zip(&lanes) {
                                    if let Some(l) = l {
                                        deposit_codes(map, w, h, &l.codes, &l.map, 24);
                                    }
                                }
                                for k in 0..4 {
                                    assert!(got[k] == want[k], "stride {stride} groups {groups} ti {ti} lane {k} aligned {aligned} short {short} skew {skew}");
                                }
                                cases += 1;
                            }
                        }
                    }
                }
            }
            assert!(cases > 400, "{cases} cases");
        }

        // Break it catches (step 6 of the draw pipeline plan): a band of the picture drawn otherwise than its columns
        // of the whole picture: boundaries rounded in band-local columns (ichnograph's case: x0 -0.03, 2.03 columns a
        // sample, a band from column 1), the join of a band's first column lost, or a span written off its band.
        #[test]
        fn bands_put_together_are_the_whole_picture() {
            fn volts(code: u16, (scale, offset): (f32, f32)) -> f32 {
                (f32::from(code) - 32768.0) * scale - offset
            }
            let h = 41usize;
            let mut cases = 0;
            for stride in [1, 2, 4] {
                for groups in [0, 2, 9, 700, 5000] {
                    let words: Vec<u16> = (0..groups * stride)
                        .map(|i| {
                            let g = i / stride;
                            match (i * 7919) % 97 {
                                0 => 0,
                                1 => u16::MAX,
                                r => (32768 + ((g as f32 / 30.0).sin() * 9000.0) as i32 + r as i32 * 40) as u16,
                            }
                        })
                        .collect();
                    let bytes: Vec<u8> = words.iter().flat_map(|code| code.to_le_bytes()).collect();
                    for (ti, xps, x0, w) in [(0.0, 2.03, -0.03, 3), (350.3, 0.37, 48.5, 97), (0.0, 0.1, -0.03, 61)] {
                        for aligned in [true, false] {
                            let lane = |k: usize| Lane {
                                codes: Codes {
                                    bytes: &bytes,
                                    words: aligned.then_some(&words[..]),
                                    stride,
                                    word: k,
                                    n: groups,
                                    affine: ([1.0 / 8192.0, -1.0 / 6000.0, 1.0 / 30_000.0, -1.0 / 8192.0][k], 0.0),
                                    volt: volts,
                                },
                                map: Map { ti, x_per_sample: xps, x0, y_per_volt: [-2.0, 3.0, -5.0, 2.0][k], y0: 20.5 },
                            };
                            let lanes: [Option<Lane>; 4] = std::array::from_fn(|k| (k < stride).then(|| lane(k)));
                            let pre = |k: usize, c: usize, r: usize| (k * 1000 + r * w + c) as u16;
                            let mut whole: [Vec<u16>; 4] =
                                std::array::from_fn(|k| (0..w * h).map(|i| pre(k, i % w, i / w)).collect());
                            deposit_lanes(&mut whole, w, h, &lanes, 24);
                            let quarter = w.div_ceil(4);
                            let mut cuts: Vec<Vec<usize>> = (0..=w).map(|c| vec![0, c, w]).collect();
                            cuts.push((0..4).map(|k| (k * quarter).min(w)).chain([w]).collect());
                            for cut in cuts {
                                let mut got: [Vec<u16>; 4] = std::array::from_fn(|_| vec![0; w * h]);
                                for band in cut.windows(2).map(|b| b[0]..b[1]) {
                                    let bw = band.len();
                                    let mut maps: [Vec<u16>; 4] = std::array::from_fn(|k| {
                                        (0..bw * h).map(|i| pre(k, band.start + i % bw.max(1), i / bw.max(1))).collect()
                                    });
                                    deposit_lanes_band(&mut maps, band.clone(), h, &lanes, 24);
                                    for (g, m) in got.iter_mut().zip(&maps) {
                                        for r in 0..h {
                                            g[r * w + band.start..r * w + band.end]
                                                .copy_from_slice(&m[r * bw..(r + 1) * bw]);
                                        }
                                    }
                                }
                                assert!(got == whole, "stride {stride} groups {groups} ti {ti} x0 {x0} cut {cut:?}");
                                cases += 1;
                            }
                        }
                    }
                }
            }
            assert!(cases > 1000, "{cases} cases");
        }

        fn compare_code_spans(mut codes: Codes<'_>, words: &[u16]) {
            use oos_dsp::columns;

            let reference = columns::Codes { words, stride: codes.stride, lane: codes.word };
            let mut portable = columns::Spans::default();
            for (w, h, x_per_sample, ti, x0, y_per_volt, y0) in [
                (0, 24, 0.375, 0.25, 0.0, 3.0, 11.5),
                (1, 24, 0.375, 2.25, -0.5, 9.0, 11.5),
                (9, 24, 0.125, 0.0, 1.0, 1.0, 11.5),
                (9, 24, 0.0625, 0.0, 1.0, 1.0, 11.5),
                (7, 24, 0.375, 2.25, -0.5, 9.0, 11.5),
                (8, 24, 1.0, 0.0, 0.0, -3.0, 11.5),
                (9, 24, 1.0, 0.0, 0.0, -3.0, 11.5),
                (63, 24, 1.0, 0.0, 0.0, 1.0, 11.5),
                (64, 24, 1.0, 0.0, 0.0, 1.0, 11.5),
                (65, 24, 1.0, 0.0, 0.0, 1.0, 11.5),
                (970, 24, 2.625, 0.375, 3.125, -3.0, 11.5),
                (17, 24, 0.5, 0.0, 21.0, 3.0, 11.5),  // Entirely off the right edge.
                (17, 24, 0.5, 0.0, -40.0, 3.0, 11.5), // Entirely off the left edge.
                (17, 24, 0.5, 0.0, 3.0, 1.0, -8.0),   // All reached columns clipped out.
                (17, 24, 0.5, 0.0, 3.0, 1.0, 32.0),
                (17, 32768, 0.5, 0.0, 3.0, 1.0, 32767.5),
            ] {
                let map = Map { ti, x_per_sample, x0, y_per_volt, y0 };
                let projection = columns::Projection { ti, x_per_sample, x0, y_per_volt, y0 };
                for scale in [1.0 / 8192.0, -1.0 / 8192.0] {
                    codes.affine.0 = scale;
                    let volts = |code| (codes.volt)(code, codes.affine);
                    assert!(columns::column_spans(reference, projection, w, h, volts, &mut portable));

                    // Pre-fill with a distinct marker to see which columns were written even when spans returns None.
                    let untouched = (0, -1);
                    let mut rendered = Spans { lo: vec![untouched.0; w], hi: vec![untouched.1; w] };
                    let result = spans(&codes, &map, 0..w, h, &mut rendered);
                    let first = portable.first_column();
                    let end = first + portable.rows().len();
                    let mut expected = vec![untouched; w];
                    expected[first..end].copy_from_slice(portable.rows());
                    let actual: Vec<_> = rendered.lo.into_iter().zip(rendered.hi).collect();
                    let layout = if codes.words.is_some() { "words" } else { "bytes" };
                    assert_eq!(
                        actual,
                        expected,
                        "{layout}, len={}, stride={}, lane={}, size={w}x{h}, map={map:?}, scale={scale}",
                        words.len(),
                        codes.stride,
                        codes.word
                    );
                    let visible = portable.rows().iter().any(|&(lo, hi)| lo <= hi);
                    assert_eq!(result.map(|(c0, c1, ..)| c0..c1), visible.then_some(first..end));
                }
            }
        }

        /// Signals for the deposit equality: sine, noisy square, noise, a ramp, clipped beyond the map, NaN gaps, flat.
        fn signals(n: usize) -> Vec<Vec<f32>> {
            let mut x = 12345u32;
            let mut rnd = move || {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                ((x >> 8) & 0xffff) as f32 / 65536.0 - 0.5
            };
            let mut out = vec![
                (0..n).map(|i| 0.9 * (i as f32 / 400.0 * std::f32::consts::TAU).sin()).collect::<Vec<f32>>(),
                (0..n).map(|i| 0.7 * (i as f32 / 37.0).sin() + 0.3 * (i as f32 / 5.3).sin()).collect(),
                (0..n).map(|i| if (i / 900) % 2 == 0 { 1.5 } else { -1.5 } + 0.0).collect(),
                (0..n).map(|i| i as f32 / n as f32 * 10.0 - 5.0).collect(),
                (0..n).map(|i| 6.0 * (i as f32 / 300.0).sin()).collect(),
                vec![0.25; n],
            ];
            out.push((0..n).map(|_| rnd()).collect());
            out.push((0..n).map(|i| if (i / 700) % 2 == 0 { 1.0 } else { -1.0 } + 0.05 * rnd()).collect());
            let mut gaps: Vec<f32> = (0..n).map(|i| (i as f32 / 90.0).sin()).collect();
            for i in (0..n).step_by(97) {
                gaps[i..(i + 13).min(n)].fill(f32::NAN);
            }
            out.push(gaps);
            out
        }

        // Break it catches: a span pass that draws other pixels than one scattered write per pixel did (rows, columns,
        // joins, clipping, NaN gaps, saturation), whichever of the two ways it adds them.
        #[test]
        fn deposit_is_bit_identical_to_the_scattered_writes() {
            let (w, h) = (970usize, 448usize);
            let mut cases = 0;
            let mut sweeps = 0;
            for n in [1_408usize, 12_512, 100_000] {
                for v in signals(n) {
                    for (xps, ti, x0) in [
                        (1.0 / 100.0, n as f64 / 2.0, 485.0),
                        (0.00776, n as f64 / 2.0 + 0.37, 485.0),
                        (0.7, 3.3, 10.0),
                        (970.0 / n as f64, 0.0, 0.0),
                        (0.0123, n as f64 * 0.9, 120.5),
                        (0.25, -40.0, 0.0),
                    ] {
                        for (ypv, y0) in [(-56.0f32, 224.0f32), (-560.0, 224.0), (37.0, 10.0), (-5.0, 447.6)] {
                            for (wgt, pre) in [(24u16, 0u16), (1, 0), (60_000, 30_000)] {
                                let m = Map { ti, x_per_sample: xps, x0, y_per_volt: ypv, y0 };
                                let (mut a, mut b) = (vec![pre; w * h], vec![pre; w * h]);
                                deposit_reference(&mut a, w, h, &v, &m, wgt);
                                deposit(&mut b, w, h, &v, &m, wgt);
                                assert!(a == b, "n {} xps {} ti {} y {} {} wgt {}", n, xps, ti, ypv, y0, wgt);
                                let mut sp = Spans::default();
                                if let Some((c0, c1, r0, r1, px)) = spans(&v[..], &m, 0..w, h, &mut sp) {
                                    sweeps += (px > sweep_cost(r1 - r0 + 1, c1 - c0)) as usize;
                                }
                                cases += 1;
                            }
                        }
                    }
                }
            }
            // both ways of adding were compared
            assert!(sweeps > 20 && sweeps < cases - 20, "{} of {} cases swept", sweeps, cases);
        }

        // Break it catches (`deposit_channels`, issue #1201): the columns' first samples worked out once and taken for a
        // channel of another count of samples or another horizontal mapping (`ti`, `x0` or `x_per_sample`), an edge off
        // by a column (the first reached column, the end of the last), a channel's samples, rows or weight given to
        // another's map, a channel left out or drawn twice, the rows it reports, short columns' extremes
        // (`Samples::extremes` below `SHORT`) that differ from the board's kernel (NaN gaps), whichever of the two ways
        // the spans are added.
        #[test]
        fn deposit_channels_equals_each_channel_on_its_own() {
            let (w, h) = (970usize, 448usize);
            let (mut cases, mut shared) = (0, 0);
            for n in [3_520usize, 1_408, 12_512, 801] {
                let sig = signals(n);
                for k in 0..sig.len() {
                    // four channels of different signals; one shorter, on another time, at another place or scale of
                    // the time axis, or off
                    let v: [&[f32]; 4] = std::array::from_fn(|c| &sig[(k + 2 * c) % sig.len()][..]);
                    for (xps, ti, x0) in [
                        (0.3104, n as f64 / 2.0 + 0.37, 485.0),
                        (970.0 / n as f64, 0.0, 0.0),
                        (0.7, 3.3, 10.0),
                        (0.25, -40.0, 0.0),
                        (0.0123, n as f64 * 0.9, 120.5),
                        (0.5, n as f64 + 30.0, 900.0),
                    ] {
                        let cases_of =
                            [(0, 24u16, 0u16), (1, 24, 0), (2, 1, 0), (3, 60_000, 30_000), (4, 24, 0), (5, 1, 0)];
                        for (last, wgt, pre) in cases_of {
                            let ys = [(-56.0f32, 224.0f32), (-560.0, 224.0), (37.0, 10.0), (-5.0, 447.6)];
                            let mut chans: [Option<(&[f32], Map)>; 4] = std::array::from_fn(|c| {
                                let (y_per_volt, y0) = ys[c];
                                Some((v[c], Map { ti, x_per_sample: xps, x0, y_per_volt, y0 }))
                            });
                            match last {
                                1 => chans[3] = chans[3].map(|(s, m)| (&s[..n - 7], m)),
                                2 => chans[3] = chans[3].map(|(s, m)| (s, Map { ti: m.ti + 0.5, ..m })),
                                3 => chans[1] = None,
                                4 => chans[2] = chans[2].map(|(s, m)| (s, Map { x0: m.x0 + 1.0, ..m })),
                                5 => {
                                    chans[0] =
                                        chans[0].map(|(s, m)| (s, Map { x_per_sample: m.x_per_sample * 1.01, ..m }))
                                }
                                _ => {}
                            }
                            let mut got = vec![vec![pre; w * h]; 4];
                            let rows = deposit_channels(&mut got, w, h, &chans, wgt);
                            shared += EDGES.with(|e| !e.borrow().is_empty()) as usize;
                            for (c, ch) in chans.iter().enumerate() {
                                let (mut want, mut each) = (vec![pre; w * h], vec![pre; w * h]);
                                let mut r = 0..0;
                                if let Some((s, m)) = ch {
                                    deposit_reference(&mut want, w, h, s, m, wgt);
                                    r = deposit(&mut each, w, h, s, m, wgt);
                                }
                                let what = format!("n {n} signal {k} xps {xps} ti {ti} case {last} CH{}", c + 1);
                                assert!(got[c] == want, "{what}: other pixels than the reference");
                                assert!(got[c] == each, "{what}: other pixels than `deposit`");
                                assert_eq!(rows[c], r, "{what}: rows");
                            }
                            cases += 1;
                        }
                    }
                }
            }
            // both ways were taken: the edges worked out once, and each channel on its own
            assert!(shared > cases / 4 && shared < cases, "{shared} of {cases} shared");
            // a short column's extremes are the board kernel's, bit for bit (zeros of both signs, NaN, infinities)
            let odd = [0.0, -0.0, f32::NAN, 1.5, -0.0, f32::INFINITY, 0.0, f32::NEG_INFINITY, -2.5, f32::NAN];
            for v in signals(300).iter().map(|v| &v[..]).chain([&odd[..]]) {
                for a in 0..v.len().min(20) {
                    for b in a..(a + SHORT).min(v.len()) {
                        let (x, y) = (v.extremes(a, b), min_max(&v[a..b]));
                        assert_eq!((x.0.to_bits(), x.1.to_bits()), (y.0.to_bits(), y.1.to_bits()), "{a}..{b}");
                    }
                }
            }
        }

        // Timing guard (tools/perf-guard.sh): the four channels of a record at 1 us/div (3,520 points each, about three
        // samples a column; the workers decode such records and draw them with `draw_frame`) with the columns' first
        // samples worked out once for all of them, against `deposit` of each channel. Never slower.
        #[test]
        #[ignore]
        fn perf_guard_deposit_channels() {
            let (w, h, n) = (970usize, 448usize, 3_520usize);
            let sig = signals(n);
            for (name, pick) in [("flat, square, ramp, noise", [5, 2, 3, 6]), ("four sines", [0, 1, 4, 8])] {
                let ys = [(-56.0f32, 100.0f32), (-56.0, 200.0), (-56.0, 300.0), (-56.0, 400.0)];
                let chans: [Option<(&[f32], Map)>; 4] = std::array::from_fn(|c| {
                    let (y_per_volt, y0) = ys[c];
                    Some((&sig[pick[c]][..], Map { ti: 1760.37, x_per_sample: 0.3104, x0: 485.0, y_per_volt, y0 }))
                });
                let (mut ma, mut mb) = (vec![vec![0u16; w * h]; 4], vec![vec![0u16; w * h]; 4]);
                let (old, new) = crate::perfguard::best_pair(
                    crate::perfguard::ROUNDS,
                    200,
                    || {
                        for (map, (v, m)) in ma.iter_mut().zip(chans.iter().flatten()) {
                            std::hint::black_box(deposit(map, w, h, v, m, 24));
                        }
                    },
                    || {
                        std::hint::black_box(deposit_channels(&mut mb, w, h, &chans, 24));
                    },
                );
                let r = new.as_secs_f64() / old.as_secs_f64();
                println!("deposit of 4 x {n} pt, {name}: each channel {old:?}, all at once {new:?} (ratio {r:.2})");
                assert!(r <= 1.0, "the columns worked out once must not cost more: ratio {r:.2}");
            }
        }

        // Timing guard (tools/perf-guard.sh): the span pass against one scattered write per pixel, per signal, at 100 k and
        // 12.5 k points over 970 columns. Never slower on short spans (square), faster on long ones (sine, noise).
        #[test]
        #[ignore]
        fn perf_guard_deposit_spans() {
            let (w, h) = (970usize, 448usize);
            let names = ["sine", "two sines", "square", "ramp", "clipped", "flat", "noise", "noisy square", "gaps"];
            let mut worst: f64 = 0.0;
            for n in [100_000usize, 12_512] {
                for (name, v) in names.iter().zip(signals(n)) {
                    let m = Map {
                        ti: n as f64 / 2.0,
                        x_per_sample: 970.0 / n as f64 * 0.8,
                        x0: 485.0,
                        y_per_volt: -56.0,
                        y0: 224.0,
                    };
                    let (mut ma, mut mb) = (vec![0u16; w * h], vec![0u16; w * h]);
                    let (old, new) = crate::perfguard::best_pair(
                        crate::perfguard::ROUNDS,
                        33,
                        || deposit_reference(&mut ma, w, h, &v, &m, 1),
                        || {
                            deposit(&mut mb, w, h, &v, &m, 1);
                        },
                    );
                    let r = new.as_secs_f64() / old.as_secs_f64();
                    worst = worst.max(r);
                    println!(
                        "deposit {} pt {}: one write per pixel {:?}, span pass {:?} (ratio {:.2})",
                        n, name, old, new, r
                    );
                }
            }
            assert!(worst <= 1.25, "the span pass must not be slower: worst ratio {:.2}", worst);
        }

        // Break it catches: dots counted in runs drawing other pixels or other weights than one add per sample (runs
        // across columns, off-map samples, NaN gaps, saturation, a run cut by an off-map sample)
        #[test]
        fn dots_are_bit_identical_to_one_add_per_sample() {
            let (w, h) = (970usize, 448usize);
            for n in [1_408usize, 12_512, 100_000] {
                for v in signals(n) {
                    for (xps, ti, x0) in [
                        (1.0 / 100.0, n as f64 / 2.0, 485.0),
                        (0.00776, n as f64 / 2.0 + 0.37, 485.0),
                        (0.7, 3.3, 10.0),
                        (0.0123, n as f64 * 0.9, 120.5),
                    ] {
                        for (ypv, y0) in [(-56.0f32, 224.0f32), (-560.0, 224.0), (37.0, 10.0), (-5.0, 447.6)] {
                            for (wgt, pre) in [(24u16, 0u16), (60_000, 30_000), (1, 65_534)] {
                                let m = Map { ti, x_per_sample: xps, x0, y_per_volt: ypv, y0 };
                                let (mut a, mut b) = (vec![pre; w * h], vec![pre; w * h]);
                                crate::fastdraw::deposit_dots_band(&mut a, w, 0, h, &v, &m, wgt);
                                deposit_dots(&mut b, w, h, &v, &m, wgt);
                                assert!(a == b, "n {} xps {} ti {} y {} {} wgt {}", n, xps, ti, ypv, y0, wgt);
                            }
                        }
                    }
                }
            }
        }

        // Break it catches (step 7, Dots from the codes): Dots drawn from the read-out words otherwise than the portable
        // reference (`oos_dsp::columns::deposit_dots`) and the decoded channel (`deposit_dots`) draw them: another word
        // of the group, a short last group, a sample of the column before or after, a negative scale, a half-row edge,
        // samples off the map (clipped codes 0 and 65535), saturation over a filled map, the runs of flat parts or the
        // single adds of noise, a column longer than the converted chunk, a band (step 7 into the bands) that takes
        // other samples at its edges than the whole picture does there or starts with the other runs choice.
        #[test]
        fn dots_from_the_codes_equal_the_portable_reference_and_the_decoded_channel() {
            fn volt(code: u16, (scale, offset): (f32, f32)) -> f32 {
                (f32::from(code) - 32768.0) * scale - offset
            }
            let (w, h) = (97usize, 60usize);
            let mut cases = 0;
            for stride in 1..=4 {
                for groups in [0usize, 1, 7, 9, 65, 1000, 12_345] {
                    let mut x = 77u32;
                    let words: Vec<u16> = (0..groups * stride)
                        .map(|i| {
                            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                            let (g, k) = (i / stride, i % stride);
                            let noise = ((x >> 8) & 0x7ff) as i32 - 1024;
                            match k {
                                // a sine with noise, clipped to the rails now and then
                                0 => (32768 + ((g as f32 / 60.0).sin() * 9000.0) as i32 + noise).clamp(0, 65535) as u16,
                                // flat with a step: runs
                                1 => 32768 + if (g / 500) % 2 == 0 { 3000 } else { 0 },
                                // the rails
                                2 => [0, u16::MAX, 32768][g % 3],
                                // noise over the whole range
                                _ => (x >> 12) as u16,
                            }
                        })
                        .collect();
                    let bytes: Vec<u8> = words.iter().flat_map(|code| code.to_le_bytes()).collect();
                    for short in [false, true] {
                        let len = if short { words.len().saturating_sub(1) } else { words.len() };
                        for lane in 0..stride {
                            let n = len.saturating_sub(lane).div_ceil(stride);
                            for (affine, aligned) in [((1.0 / 8192.0, 0.125), true), ((-1.0 / 6000.0, -0.25), false)] {
                                let codes = Codes {
                                    bytes: &bytes[..2 * len],
                                    words: aligned.then_some(&words[..len]),
                                    stride,
                                    word: lane,
                                    n,
                                    affine,
                                    volt,
                                };
                                let decoded: Vec<f32> = (0..n).map(|i| codes.at(i)).collect();
                                let reference = oos_dsp::columns::Codes { words: &words[..len], stride, lane };
                                let scale = oos_dsp::codes::Scale { zero: 32768, per_code: affine.0, offset: affine.1 };
                                for (ti, xps, x0) in [
                                    (n as f64 / 2.0, 0.8 * w as f64 / n.max(1) as f64, 48.0),
                                    (3.3, 0.37, 2.0),
                                    (0.0, 0.05, -5.0),
                                    (0.0, 0.5, 0.0),
                                    // every sample in one column
                                    (0.0, 1.0 / 50_000.0, 0.0),
                                ] {
                                    for (ypv, y0) in [(-8.0f32, 30.0f32), (6.0, 29.5), (-30.0, 0.0)] {
                                        let map = Map { ti, x_per_sample: xps, x0, y_per_volt: ypv, y0 };
                                        let p = oos_dsp::columns::Projection {
                                            ti,
                                            x_per_sample: xps,
                                            x0,
                                            y_per_volt: ypv,
                                            y0,
                                        };
                                        for (wgt, pre) in [(24u16, 0u16), (60_000, 30_000), (1, 65_534)] {
                                            let fill = |i: usize| if i.is_multiple_of(3) { pre } else { pre / 2 };
                                            let mut want: Vec<u16> = (0..w * h).map(fill).collect();
                                            let (mut got, mut dec) = (want.clone(), want.clone());
                                            assert!(oos_dsp::columns::deposit_dots(
                                                reference, p, scale, w, h, wgt, &mut want
                                            ));
                                            deposit_dots_codes(&mut got, w, h, &codes, &map, wgt);
                                            deposit_dots(&mut dec, w, h, &decoded, &map, wgt);
                                            let what = format!("stride {stride} groups {groups} short {short} lane {lane} {affine:?} {map:?} {wgt}");
                                            assert!(got == want, "{what}: not the portable reference");
                                            assert!(dec == want, "{what}: the decoded channel");
                                            // bands of the global columns put together: the same picture
                                            let mut banded: Vec<u16> = (0..w * h).map(fill).collect();
                                            for cols in [0..13, 13..14, 14..60, 60..w] {
                                                let bw = cols.len();
                                                let mut band: Vec<u16> = (0..h)
                                                    .flat_map(|r| banded[r * w + cols.start..r * w + cols.end].to_vec())
                                                    .collect();
                                                deposit_dots_codes_band(&mut band, cols.clone(), h, &codes, &map, wgt);
                                                for r in 0..h {
                                                    banded[r * w + cols.start..r * w + cols.end]
                                                        .copy_from_slice(&band[r * bw..(r + 1) * bw]);
                                                }
                                            }
                                            assert!(banded == want, "{what}: the bands put together");
                                            cases += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            assert!(cases > 4000, "{cases} cases");
        }

        // Break it catches (step 7): a row table (`row_table`) that puts any of the 65,536 codes on another row than
        // `deposit_dots` puts its decoded volts, or on the map where they fall off it: rows halved past a change of row,
        // a half-row edge, both scale signs, a flat mapping, rows beyond the rails, a mapping that overflows to infinity,
        // a non-finite scale (every code evaluated), and a table of another channel or view taken for this one.
        #[test]
        fn a_row_table_puts_every_code_on_the_row_of_its_volts() {
            fn volt(code: u16, (scale, offset): (f32, f32)) -> f32 {
                (f32::from(code) - 32768.0) * scale - offset
            }
            let mut tables = Vec::new();
            let mut cases = 0;
            for _round in 0..2 {
                for affine in [(1.0 / 8192.0, 0.125), (-1.0 / 6000.0, -0.25), (1e-5, 0.0), (f32::NAN, 0.0)] {
                    for (ypv, y0, h) in [
                        (-56.0f32, 224.0f32, 448usize),
                        (6.0, 29.5, 60),
                        (-0.5, 0.5, 2),
                        (0.0, 10.5, 20),
                        (0.0, -0.5, 20),
                        (-3e38, 224.0, 448),
                        (-1e6, 1.0, 1080),
                    ] {
                        let codes = Codes { bytes: &[], words: None, stride: 1, word: 0, n: 0, affine, volt };
                        let m = Map { ti: 0.0, x_per_sample: 1.0, x0: 0.0, y_per_volt: ypv, y0 };
                        let row = sample_row(&m, h);
                        let rows = row_table(&mut tables, &codes, &m, h);
                        for k in 0..=u16::MAX {
                            let want = row(volt(k, affine)).map_or(OFF, |r| r as u16);
                            assert_eq!(rows[k as usize], want, "code {k} {affine:?} {m:?} h {h}");
                        }
                        assert!(tables.len() <= ROW_TABLES);
                        cases += 1;
                    }
                }
            }
            assert_eq!(cases, 56);
        }

        // Timing guard (tools/perf-guard.sh): dots in runs against one add per sample, per signal at 100 k points.
        #[test]
        #[ignore]
        fn perf_guard_dots() {
            let (w, h) = (970usize, 448usize);
            let names = ["sine", "two sines", "square", "ramp", "clipped", "flat", "noise", "noisy square", "gaps"];
            let n = 100_000usize;
            let mut worst: f64 = 0.0;
            for (name, v) in names.iter().zip(signals(n)) {
                let m = Map {
                    ti: n as f64 / 2.0,
                    x_per_sample: 970.0 / n as f64 * 0.8,
                    x0: 485.0,
                    y_per_volt: -56.0,
                    y0: 224.0,
                };
                let (mut ma, mut mb) = (vec![0u16; w * h], vec![0u16; w * h]);
                let (old, new) = crate::perfguard::best_pair(
                    crate::perfguard::ROUNDS,
                    22,
                    || crate::fastdraw::deposit_dots_band(&mut ma, w, 0, h, &v, &m, 1),
                    || deposit_dots(&mut mb, w, h, &v, &m, 1),
                );
                let r = new.as_secs_f64() / old.as_secs_f64();
                worst = worst.max(r);
                println!("dots {} pt {}: one add per sample {:?}, runs {:?} (ratio {:.2})", n, name, old, new, r);
            }
            assert!(worst <= 1.25, "dots in runs must not be slower: worst ratio {:.2}", worst);
        }
    }
}

#[cfg(test)]
pub use whole::deposit;
pub use whole::{
    deposit_channels, deposit_dots, deposit_dots_codes, deposit_dots_codes_band, deposit_lanes, deposit_lanes_band,
    min_max, Codes, Lane,
};

#[cfg(test)]
mod validation;

#[cfg(test)]
mod tests {
    // The whole-map and packed (with its fold) renderer routes, and the row-band test reference, give native-code dots.
    #[test]
    fn dots_routes_match_native_codes() {
        use oos_dsp::{
            codes::{volt, Scale},
            columns::{self, Projection},
        };

        let (w, h) = (19, 9);
        let noisy: Vec<u16> = (0..256u16).map(|i| 2048 + (i * 73 % 256) - 128).collect();
        let flat = vec![2048; 256];
        for samples in [&noisy[..], &flat[..], &[2047, 2048, 2049, 2048][..]] {
            let words: Vec<u16> = samples.iter().flat_map(|&x| [0, x, 65535]).collect();
            let codes = columns::Codes { words: &words[..words.len() - 1], stride: 3, lane: 1 };
            for scale in
                [Scale { zero: 2048, per_code: 0.5, offset: 0.0 }, Scale { zero: 2048, per_code: -0.037, offset: 0.19 }]
            {
                let volts: Vec<_> = samples.iter().map(|&x| volt(x, scale)).collect();
                for (ti, xps, x0, y0) in
                    [(0.0, 1.0, 0.0, 4.0), (37.25, 0.125, 1.5, 4.5), (0.0, 0.0625, 0.0, -0.5), (0.0, 0.0625, 0.0, 8.5)]
                {
                    let m = Map { ti, x_per_sample: xps, x0, y_per_volt: 1.0, y0 };
                    let projection = Projection { ti, x_per_sample: xps, x0, y_per_volt: 1.0, y0 };
                    // At most 256 samples: the weight 4,096 puts over 65,535 on a pixel of the flat record,
                    // which saturates (as differences it wrapped); a dirty destination saturates during the fold.
                    for weight in [0, 1, 255, 4_096] {
                        for dirty in [false, true] {
                            let initial: Vec<u16> =
                                (0..w * h).map(|i| if dirty { u16::MAX - (i % 17) as u16 } else { 0 }).collect();
                            let mut expected = initial.clone();
                            assert!(columns::deposit_dots(codes, projection, scale, w, h, weight, &mut expected));
                            let context = format!(
                                "samples={} first={} {scale:?} {m:?} weight={weight} dirty={dirty}",
                                samples.len(),
                                samples[0]
                            );
                            let mut whole = initial.clone();
                            deposit_dots(&mut whole, w, h, &volts, &m, weight);
                            assert_eq!(whole, expected, "whole {context}");
                            let mut rows = initial.clone();
                            for (i, band) in rows.chunks_mut(w * 4).enumerate() {
                                deposit_dots_band(band, w, i * 4, h, &volts, &m, weight);
                            }
                            assert_eq!(rows, expected, "row bands {context}");
                            let mut packed = initial;
                            let mut acc = vec![0; w * (h + 1)];
                            for bc in [1, 7, w] {
                                // Restore the starting contents before each independent band partition.
                                for (i, cell) in packed.iter_mut().enumerate() {
                                    *cell = if dirty { u16::MAX - (i % 17) as u16 } else { 0 };
                                }
                                for (i, band) in acc.chunks_mut(bc * (h + 1)).enumerate() {
                                    deposit_dots_t(band, h, i * bc, &volts, &m, weight);
                                }
                                fold_dots_t(&mut packed, &mut acc, w, h, bc, 0..h);
                                assert_eq!(packed, expected, "packed bands {bc} {context}");
                                assert!(acc.iter().all(|&x| x == 0), "uncleared accumulator {context}");
                            }
                        }
                    }
                }
            }
        }
    }

    /// Spans of random heights in random columns (some saturating), folded by rows in bands: the same map as the
    /// first fold column by column, for several row ranges, band widths and widths that are no multiple of them.
    #[test]
    fn fold_by_rows_equals_fold_by_columns() {
        let mut seed = 12345u64;
        let mut rnd = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % n
        };
        for &(w, h, lo, hi, bc) in &[
            (1000usize, 480usize, 0usize, 480usize, 512usize),
            (1000, 480, 0, 480, 1000),
            (77, 50, 3, 41, 20),
            (64, 64, 0, 64, 1),
            (33, 31, 30, 31, 32),
        ] {
            let hp = h + 1;
            let (mut acc, mut cols) = (vec![0u16; w * hp], vec![0u16; w * hp]);
            for _ in 0..w * 3 {
                let c = rnd(w);
                let r0 = lo + rnd(hi - lo);
                let r1 = r0 + rnd(hi - r0);
                let wgt = if rnd(10) == 0 { 40000 } else { 1 + rnd(300) as u16 };
                let (b, x) = (c / bc, c % bc);
                let bw = bc.min(w - b * bc);
                diff_span(&mut acc[b * bc * hp..][..bw * hp], bw, x, r0, r1, wgt);
                diff_span(&mut cols[c * hp..][..hp], 1, 0, r0, r1, wgt);
            }
            let mut base = vec![0u16; w * h];
            for x in base.iter_mut() {
                *x = rnd(3000) as u16;
            }
            let (mut m1, mut m2) = (base.clone(), base);
            fold_t(&mut m1, &mut acc, w, h, bc, lo..hi);
            fold_t_cols(&mut m2, &mut cols, w, h, lo..hi);
            assert!(m1 == m2, "{w}x{h} rows {lo}..{hi} bands of {bc}");
            assert!(acc.iter().all(|&x| x == 0) && cols.iter().all(|&x| x == 0));
        }
    }

    #[test]
    fn fold_reuses_packed_bands_and_leaves_other_rows_alone() {
        let (w, h, bc) = (5, 4, 3);
        let hp = h + 1;
        let mut acc = vec![0; w * hp];
        let mut cols = acc.clone();
        let mut map = vec![100; w * h];
        let mut expected = map.clone();
        // Row zero is outside both folds. The final column belongs to the short band.
        acc[bc * hp + 1] = 77;
        cols[4 * hp] = 77;
        let clean = acc.clone();
        for row in [1, h - 1] {
            for weight in [u16::MAX, 10] {
                diff_span(&mut acc[bc * hp..], w - bc, 1, row, row, weight);
                diff_span(&mut cols[4 * hp..], 1, 0, row, row, weight);
            }
            diff_span(&mut acc[..bc * hp], bc, 0, row, row, u16::MAX);
            diff_span(&mut cols[..hp], 1, 0, row, row, u16::MAX);
            fold_t(&mut map, &mut acc, w, h, bc, row..row + 1);
            fold_t_cols(&mut expected, &mut cols, w, h, row..row + 1);
            assert_eq!(map, expected);
            assert_eq!(acc, clean);
        }
        // The caller reports this range when no record touched a row.
        let untouched = (usize::MAX, 0);
        fold_t(&mut map, &mut acc, w, h, bc, untouched.0..untouched.1);
        assert_eq!(map, expected);
        assert_eq!(acc, clean);
        fold_t(&mut [], &mut [], 0, h, 1, 0..h);
    }

    /// Time of a fold of a full map of tall spans (cargo test --release fold_speed -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn fold_speed() {
        let (w, h, bc) = (1024usize, 456usize, 512usize);
        let hp = h + 1;
        let span = |c: usize, k: usize| ((k * 7 + c) % 200, 250 + (k * 11 + c) % 200);
        let time = |f: &mut dyn FnMut(&mut [u16], &mut [u16]), fill: &dyn Fn(&mut [u16])| {
            let (mut map, mut acc, mut best) = (vec![0u16; w * h], vec![0u16; w * hp], f64::MAX);
            for _ in 0..30 {
                fill(&mut acc);
                let t = std::time::Instant::now();
                f(&mut map, &mut acc);
                best = best.min(t.elapsed().as_secs_f64());
            }
            best * 1e3
        };
        let rows = time(&mut |m, a| fold_t(m, a, w, h, bc, 0..h), &|acc| {
            for c in 0..w {
                let (b, x) = (c / bc, c % bc);
                for k in 0..20 {
                    let (r0, r1) = span(c, k);
                    diff_span(&mut acc[b * bc * hp..][..bc * hp], bc, x, r0, r1, 3);
                }
            }
        });
        let cols = time(&mut |m, a| fold_t_cols(m, a, w, h, 0..h), &|acc| {
            for c in 0..w {
                for k in 0..20 {
                    let (r0, r1) = span(c, k);
                    diff_span(&mut acc[c * hp..][..hp], 1, 0, r0, r1, 3);
                }
            }
        });
        println!("fold rows {rows:.3} ms, columns {cols:.3} ms");
    }

    use super::*;

    /// The poller's CPU from `/proc`: the busiest `cmpl_status_th*` thread, the others and other names left out.
    #[test]
    fn dma_poller_is_the_busiest_completion_thread() {
        let line = |name: &str, ut: u64, st: u64, cpu: usize| {
            format!("123 ({}) S 2 0 0 0 -1 2129984 0 0 0 0 {} {} 0 0 20 0 1 0 50 0 0 18446744073709551615 0 0 0 0 0 0 0 2147483647 0 0 0 0 17 {} 0 0 0 0 0", name, ut, st, cpu)
        };
        assert_eq!(stat_time_cpu(&line("cmpl status th", 7, 5, 2)), Some((12, 2)));
        let dir = crate::ui::testkit::Scratch::new("poller");
        for (pid, name, ut, cpu) in [
            ("10", "cmpl_status_th0", 3, 0),
            ("11", "cmpl_status_th1", 9000, 1),
            ("12", "cmpl_status_th2", 0, 2),
            ("13", "busyloop", 99999, 3),
            ("self", "cmpl_status_th9", 99999, 3),
        ] {
            let d = dir.join(pid);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("comm"), format!("{}\n", name)).unwrap();
            std::fs::write(d.join("stat"), line(name, ut, 0, cpu)).unwrap();
        }
        let procs = || std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path());
        assert_eq!(dma_poller_cpu(procs()), Some(1));
        // a driver that never polled (interrupt mode): no core to avoid
        std::fs::write(dir.join("11/stat"), line("cmpl_status_th1", 0, 0, 1)).unwrap();
        std::fs::write(dir.join("10/stat"), line("cmpl_status_th0", 0, 0, 0)).unwrap();
        assert_eq!(dma_poller_cpu(procs()), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A slow sine with noise larger than the band, the hardware point on the falling edge: the smoothed search finds
    /// the rising edge half a period away, never the noise on the falling one.
    #[test]
    fn smoothed_search_takes_the_trend_not_the_noise() {
        // 12500 samples a period, amplitude 0.55, noise +-0.075 (pseudo random), level 0, band 0.06
        let mut r = 12345u32;
        let v: Vec<f32> = (0..50_000)
            .map(|k| {
                r = r.wrapping_mul(1_103_515_245).wrapping_add(12345);
                0.55 * (k as f32 / 12500.0 * std::f32::consts::TAU).sin() + ((r >> 16) as f32 / 65536.0 - 0.5) * 0.15
            })
            .collect();
        for pre in [6250 + 130, 6250 - 40, 6250, 18750 + 200] {
            let (e, any) = edge_smooth(&v, pre, EdgeSeek::new(0.0, 0.06, true, false, 31_250, 62), |_| true);
            let t = e.unwrap();
            assert!((t - 12500.0).abs() < 60.0 || (t - 25000.0).abs() < 60.0, "pre {}: {}", pre, t);
            assert!(!any.unwrap().rising, "pre {}: the nearest edge is the falling one", pre);
        }
        // at the rising edge itself
        assert!(
            (edge_smooth(&v, 12_480, EdgeSeek::new(0.0, 0.06, true, false, 31_250, 62), |_| true).0.unwrap() - 12500.0)
                .abs()
                < 60.0
        );
        // falling, nearer the one at 6250 than the one at 18750 (from 12480 both are about as far: the comparators fire
        // at the first crossing, so the noise decides which is nearer)
        assert!(
            (edge_smooth(&v, 11_000, EdgeSeek::new(0.0, 0.06, false, false, 31_250, 62), |_| true).0.unwrap() - 6250.0)
                .abs()
                < 60.0
        );
    }

    // Break it catches: the software trigger arming on noise the hardware ignores. A 0..5 V square with +-0.1 V noise
    // and the level 0.15 V above the low rail at 1 V/div (h = 0.3 V): the hardware never arms a rising edge (it needs
    // a sample below -0.15 V), so it forces frames, and the software must not find "edges" in that noise
    #[test]
    fn a_level_on_the_noise_of_a_rail_finds_no_edge() {
        let mut r = 777u32;
        let v: Vec<f32> = (0..20_000)
            .map(|k| {
                r = r.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (if (k / 5000) % 2 == 1 { 5.0 } else { 0.0 }) + ((r >> 16) as f32 / 65536.0 - 0.5) * 0.2
            })
            .collect();
        for l in [1usize, 4, 16] {
            for pre in [1000, 2500, 12_000] {
                let (e, any) = edge_smooth(&v, pre, EdgeSeek::new(0.15, 0.3, true, false, 9000, l), |_| true);
                assert_eq!(e, None, "l {} pre {}", l, pre);
                // the falling edges arm (from 5 V) and fire
                assert!(any.is_some_and(|x| !x.rising), "l {} pre {}", l, pre);
            }
        }
        // the level in the middle: the rising edges are found at their crossings
        let (e, _) = edge_smooth(&v, 5100, EdgeSeek::new(2.5, 0.3, true, false, 9000, 1), |_| true);
        assert!((e.unwrap() - 5000.0).abs() < 1.0);
    }

    #[test]
    fn spans_per_column_and_joined_edges() {
        let (w, h) = (10, 20);
        let mut map = vec![0u16; w * h];
        // a square: 4 samples per column, low (row 15) for 5 columns, then high (row 5)
        let v: Vec<f32> = (0..40).map(|k| if k < 20 { 0.0 } else { 1.0 }).collect();
        let m = Map { ti: 0.0, x_per_sample: 0.25, x0: 0.0, y_per_volt: -10.0, y0: 15.0 };
        deposit(&mut map, w, h, &v, &m, 1);
        let col = |c: usize| (0..h).filter(|&r| map[r * w + c] > 0).collect::<Vec<_>>();
        assert_eq!(col(2), [15]);
        // column 5 holds the step: joined from row 15 (last low sample) up to row 5
        assert_eq!(col(5), (5..=15).collect::<Vec<_>>());
        assert_eq!(col(7), [5]);
        // samples off screen are skipped; a shift by ti moves the step
        let mut map2 = vec![0u16; w * h];
        deposit(&mut map2, w, h, &v, &Map { ti: 8.0, ..m }, 1);
        assert_eq!((0..h).filter(|&r| map2[r * w + 3] > 0).count(), 11);
        // dots: only the sample rows, no join across the step, 4 samples per column add up
        let mut map3 = vec![0u16; w * h];
        deposit_dots(&mut map3, w, h, &v, &m, 1);
        let col3 = |c: usize| (0..h).filter(|&r| map3[r * w + c] > 0).collect::<Vec<_>>();
        assert_eq!((col3(5), map3[5 * w + 5], col3(4)), (vec![5], 4, vec![15]));
    }
}
