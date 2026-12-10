// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The lines of a trace of points (a sparse screen record: 3600 points over a picture about a thousand columns wide),
//! reduced to one vertical span of rows a column (kernel `line_spans`, ADR 0083). The caller puts the spans into the
//! picture; this is the geometry, on plain slices.
//!
//! A point has a column (`xs`, in columns, never decreasing) and a row (`Rows::row` of its value). The line segments
//! between consecutive points give each column its rows as follows. A segment inside one column widens the column's
//! extremes (in rows, rounded once at the end). A segment from one column to a later one is cut at the column edges:
//! each column it crosses gets the piece of the segment inside it, rounded on its own (`piece`). A column's span is
//! the union of those rounded rows that lie inside the picture. A value that is not finite ends the line.
//!
//! `reference` is that definition, point by point. `planned` gives the same spans for every input, in less time where
//! it applies: the columns of the points are the same for every record of a view, so a `Plan` worked out once for a
//! view keeps the point runs of each column and, for each crossing of an edge, the fractions `reference` works out
//! again for every record (a division and four clamps). It applies where every crossing goes to the next column and
//! the rows of the record are finite and within `BOUND`, and takes `reference` otherwise.

use std::cell::RefCell;

/// A span of the picture: column, first row, last row (first <= last, both inside the picture).
pub type Span = (i32, i32, i32);

/// The kernel `line_spans`: (the plan of the view, the values of the points, their rows, the columns to give spans for
/// as `lo..hi`, the rows of the picture, spans appended in column order). The values are volts; the point columns of
/// the plan and the number of points belong together.
pub type LineSpans = fn(&Plan, &[f32], Rows, (i32, i32), i32, &mut Vec<Span>);

/// How a value maps to a row: `cy - (value + offset) * k_y`, the expression of the screen's rows with two f32 roundings
/// at the sum and the product.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rows {
    pub cy: f32,
    pub offset: f32,
    pub k_y: f32,
}

impl Rows {
    /// The row of `value` (not rounded).
    #[inline(always)]
    pub fn row(self, value: f32) -> f32 {
        self.cy - (value + self.offset) * self.k_y
    }

    /// Whether the rows of finite values are never NaN, so that the lines apply: a finite sum times a finite non-zero
    /// factor is finite or infinite, never NaN, and so is a finite centre minus it.
    pub fn plain(self) -> bool {
        self.cy.is_finite() && self.offset.is_finite() && self.k_y.is_finite() && self.k_y != 0.0
    }
}

/// The fractions of a segment inside the two columns it crosses (`piece`), as the reference works them out: column
/// `cx0` of the point before from `ta0` to `tb0`, column `cx1` of the point after from `ta1` to `tb1`.
#[derive(Clone, Copy, Debug)]
struct Cross {
    ta0: f32,
    tb0: f32,
    ta1: f32,
    tb1: f32,
}

/// The runs of points that share a column, and the crossings between them: run `r` is the points
/// `start[r]..start[r + 1]` in column `col[r]`, and `cross[r]` is the segment from its last point to the first of run
/// `r + 1`, which goes to the next column.
#[derive(Debug)]
struct Runs {
    start: Vec<u32>,
    col: Vec<i32>,
    cross: Vec<Cross>,
}

/// What `reference` and `planned` need to know of a view: the columns of its points (`xs`, never decreasing, and their
/// floors `cols`), and the runs and crossings the planned version uses (not where a segment skips a column, or a column
/// is not finite).
#[derive(Debug)]
pub struct Plan {
    xs: Vec<f32>,
    cols: Vec<i32>,
    runs: Option<Runs>,
}

impl Plan {
    /// The plan of points at the columns `xs` with floors `cols`, never decreasing (a decrease gives no spans in the
    /// reference either; the caller takes another way then).
    pub fn new(xs: &[f32], cols: &[i32]) -> Plan {
        assert_eq!(xs.len(), cols.len(), "a floor for every column");
        Plan { xs: xs.to_vec(), cols: cols.to_vec(), runs: runs(xs, cols) }
    }

    /// The number of points.
    pub fn len(&self) -> usize {
        self.xs.len()
    }

    /// No points.
    pub fn is_empty(&self) -> bool {
        self.xs.is_empty()
    }
}

/// The runs of `plan`, where each crossing goes to the next column and all columns are finite.
fn runs(xs: &[f32], cols: &[i32]) -> Option<Runs> {
    if xs.is_empty() || !xs.iter().all(|x| x.is_finite()) {
        return None;
    }
    let mut r = Runs { start: vec![0], col: vec![cols[0]], cross: Vec::new() };
    for k in 1..xs.len() {
        let (cx0, cx1) = (cols[k - 1], cols[k]);
        if cx0 == cx1 {
            continue;
        }
        if i64::from(cx1) - i64::from(cx0) != 1 {
            return None;
        }
        let (x0, x1) = (xs[k - 1], xs[k]);
        // the expressions of `reference`
        let inv = 1.0 / (x1 - x0);
        let t = |cx: i32, past: f32| (((cx as f32) + past - x0) * inv).clamp(0.0, 1.0);
        r.cross.push(Cross { ta0: t(cx0, 0.0), tb0: t(cx0, 1.0), ta1: t(cx1, 0.0), tb1: t(cx1, 1.0) });
        r.start.push(k as u32);
        r.col.push(cx1);
    }
    r.start.push(xs.len() as u32);
    Some(r)
}

/// The rows of a piece of a line from row `ya` to row `yb` in the picture of `top + 1` rows, rounded: `(first, last)`,
/// or (MAX, MIN) when it lies outside. Unions of these take `min` of the first and `max` of the last.
#[inline(always)]
fn piece(ya: f32, yb: f32, top: i32) -> (i32, i32) {
    let (lo, hi) = if ya < yb { (ya, yb) } else { (yb, ya) };
    let (r0, r1) = ((lo.round() as i32).max(0), (hi.round() as i32).min(top));
    if r0 <= r1 {
        (r0, r1)
    } else {
        (i32::MAX, i32::MIN)
    }
}

/// The union of two results of `piece`.
#[inline(always)]
fn join(a: (i32, i32), b: (i32, i32)) -> (i32, i32) {
    (a.0.min(b.0), a.1.max(b.1))
}

/// The column being collected by `reference`: its number `c` (`i32::MIN` before the first), the extremes of the rows
/// of its segments (`lo` > `hi` without one), and the rows `a`..=`b` of the crossing pieces (`a` > `b` without one).
/// Kept in locals of the loop: in a struct behind a reference each point waited for the store of the one before.
#[derive(Clone, Copy)]
struct Column {
    c: i32,
    lo: f32,
    hi: f32,
    a: i32,
    b: i32,
}

impl Column {
    const NONE: Column = Column { c: i32::MIN, lo: f32::INFINITY, hi: f32::NEG_INFINITY, a: i32::MAX, b: i32::MIN };

    /// Its span, if it has rows in a picture `hi` rows high.
    #[inline]
    fn span(self, hi: i32) -> Option<(i32, i32)> {
        let (mut a, mut b) = (self.a, self.b);
        if self.lo <= self.hi {
            let (r0, r1) = ((self.lo.round() as i32).max(0), (self.hi.round() as i32).min(hi - 1));
            if r0 <= r1 {
                (a, b) = (a.min(r0), b.max(r1));
            }
        }
        (a <= b).then_some((a, b))
    }
}

/// The kernel `line_spans`, point by point: the spans of the segments between the points `v` (columns `plan.xs`, their
/// floors, never decreasing, rows `rows`), each column's span once and in column order, for the columns `c_lo..c_hi`
/// (`c_lo` >= 0) of a picture `hi` rows high, appended to `out`; a value that is not finite ends the line. The rows of
/// finite values must not be NaN (`Rows::plain`).
///
/// A faster version appends the same spans for every input.
pub fn reference(plan: &Plan, v: &[f32], rows: Rows, (c_lo, c_hi): (i32, i32), hi: i32, out: &mut Vec<Span>) {
    debug_assert!(c_lo >= 0, "i32::MIN marks no column");
    let mut col = Column::NONE;
    // the column `c` from here on: the one before is put first
    let mut start = |col: &mut Column, c: i32| {
        if col.c != c {
            if let Some((a, b)) = col.span(hi) {
                out.push((col.c, a, b));
            }
            *col = Column { c, ..Column::NONE };
        }
    };
    // the point before: column, row, floor of the column; none after a gap
    let (mut x0, mut y0, mut cx0, mut joined) = (0.0f32, 0.0f32, 0i32, false);
    for ((&val, &x1), &cx1) in v.iter().zip(&plan.xs).zip(&plan.cols) {
        if !val.is_finite() {
            joined = false;
            start(&mut col, i32::MIN);
            continue;
        }
        let y1 = rows.row(val);
        if joined && cx1 >= c_lo && cx0 < c_hi {
            if cx0 == cx1 {
                start(&mut col, cx1);
                (col.lo, col.hi) = (col.lo.min(y0.min(y1)), col.hi.max(y0.max(y1)));
            } else {
                let inv = 1.0 / (x1 - x0);
                for cx in cx0.max(c_lo)..=cx1.min(c_hi - 1) {
                    let ta = ((cx as f32 - x0) * inv).clamp(0.0, 1.0);
                    let tb = ((cx as f32 + 1.0 - x0) * inv).clamp(0.0, 1.0);
                    let (ya, yb) = (y0 + (y1 - y0) * ta, y0 + (y1 - y0) * tb);
                    let (lo, hi_) = if ya < yb { (ya, yb) } else { (yb, ya) };
                    let r0 = (lo.round() as i32).max(0);
                    let r1 = (hi_.round() as i32).min(hi - 1);
                    if r0 <= r1 {
                        start(&mut col, cx);
                        (col.a, col.b) = (col.a.min(r0), col.b.max(r1));
                    }
                }
            }
        }
        (x0, y0, cx0, joined) = (x1, y1, cx1, true);
    }
    start(&mut col, i32::MIN);
}

/// The largest absolute row `planned` takes: the difference of two rows and its product with a fraction stay finite.
pub const BOUND: f32 = 1e30;

thread_local! {
    /// the rows of the points of `planned`
    static ROWS: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

/// `reference` through the plan of the view: the same spans. The rows of the points in one pass, then for each column
/// the extremes of its run of points and the pieces of the two segments that cross its edges, from the fractions the
/// plan keeps. Where the plan has no runs, a row is not finite or beyond `BOUND`, or the points are not those of the
/// plan, it is `reference`.
pub fn planned(plan: &Plan, v: &[f32], rows: Rows, cols: (i32, i32), hi: i32, out: &mut Vec<Span>) {
    let Some(runs) = plan.runs.as_ref().filter(|_| v.len() == plan.len()) else {
        return reference(plan, v, rows, cols, hi, out);
    };
    let done = ROWS.with(|y| {
        let mut y = y.borrow_mut();
        y.clear();
        y.extend(v.iter().map(|&x| rows.row(x)));
        // not finite (a gap, or a row beyond the f32 range) or large: the reference's arithmetic decides
        if !y.iter().fold(true, |ok, &r| ok & (r.abs() <= BOUND)) {
            return false;
        }
        spans(runs, &y, cols, hi, out);
        true
    });
    if !done {
        reference(plan, v, rows, cols, hi, out);
    }
}

/// The spans of the runs for the finite rows `y` (see `planned`).
fn spans(runs: &Runs, y: &[f32], (c_lo, c_hi): (i32, i32), hi: i32, out: &mut Vec<Span>) {
    let top = hi.saturating_sub(1);
    let none = (i32::MAX, i32::MIN);
    // the piece of the crossing before the run, in the run's column
    let mut enter = none;
    for (r, &cx) in runs.col.iter().enumerate() {
        if cx >= c_hi {
            break;
        }
        // the column before the first has no span but its crossing gives the first one its entering piece
        let inside = cx >= c_lo;
        if !inside && cx + 1 < c_lo {
            continue;
        }
        let (s, e) = (runs.start[r] as usize, runs.start[r + 1] as usize);
        let mut span = if inside { enter } else { none };
        if inside && e - s >= 2 {
            let run = &y[s..e];
            let (lo, hi_) = run.iter().fold((run[0], run[0]), |(lo, hi), &r| (lo.min(r), hi.max(r)));
            span = join(span, piece(lo, hi_, top));
        }
        enter = none;
        if let Some(c) = runs.cross.get(r) {
            let (y0, y1) = (y[e - 1], y[e]);
            let d = y1 - y0;
            if inside {
                span = join(span, piece(y0 + d * c.ta0, y0 + d * c.tb0, top));
            }
            enter = piece(y0 + d * c.ta1, y0 + d * c.tb1, top);
        }
        if span.0 <= span.1 {
            out.push((cx, span.0, span.1));
        }
    }
}

#[cfg(test)]
mod tests;
