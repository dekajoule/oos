// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

/// A small generator for the cases (xorshift).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

fn plan_of(xs: &[f32]) -> Plan {
    let floors: Vec<i32> = xs.iter().map(|x| x.floor() as i32).collect();
    Plan::new(xs, &floors)
}

fn run(f: LineSpans, plan: &Plan, v: &[f32], rows: Rows, cols: (i32, i32), hi: i32) -> Vec<Span> {
    let mut out = Vec::new();
    f(plan, v, rows, cols, hi, &mut out);
    out
}

// Break it catches: the definition itself changed (a piece rounded as a whole column, the order of the spans, the
// clipping to the picture), by two cases worked by hand: a flat line and a slope crossing an edge.
#[test]
fn the_reference_gives_the_spans_worked_by_hand() {
    let rows = Rows { cy: 10.0, offset: 0.0, k_y: 1.0 };
    let flat = plan_of(&[0.5, 1.5, 2.5]);
    assert_eq!(run(reference, &flat, &[0.0; 3], rows, (0, 9), 20), [(0, 10, 10), (1, 10, 10), (2, 10, 10)]);
    // rows 10 and 6: column 0 from row 10 to 8 (half way across the edge), column 1 from 8 to 6
    let slope = plan_of(&[0.5, 1.5]);
    assert_eq!(run(reference, &slope, &[0.0, 4.0], rows, (0, 9), 20), [(0, 8, 10), (1, 6, 8)]);
    // only the columns asked for, and a picture 9 rows high cuts the rows above it
    assert_eq!(run(reference, &slope, &[0.0, 4.0], rows, (1, 9), 9), [(1, 6, 8)]);
    assert_eq!(run(reference, &slope, &[0.0, 4.0], rows, (0, 9), 9), [(0, 8, 8), (1, 6, 8)]);
    // a value that is not a number ends the line: two points of one column left alone give no segment
    let gap = plan_of(&[0.2, 0.4, 0.6, 0.8]);
    assert_eq!(run(reference, &gap, &[0.0, f32::NAN, 1.0, 2.0], rows, (0, 9), 20), [(0, 8, 9)]);
}

/// The points of a view: columns never decreasing, `step` columns apart on average, some on the same place.
fn view(rng: &mut Rng, n: usize, step: f32, x_start: f32) -> Vec<f32> {
    let mut x = x_start;
    (0..n)
        .map(|_| {
            x += if rng.next() < 0.1 { 0.0 } else { step * 2.0 * rng.next() };
            x
        })
        .collect()
}

/// The values of a record of kind `kind` (`n` points), see the cases in the tests below.
fn values(rng: &mut Rng, n: usize, kind: usize) -> Vec<f32> {
    let mut y = 0.0f32;
    (0..n)
        .map(|_| {
            let r = rng.next();
            y = match kind {
                // a slow walk across the picture and beyond its edges
                0 => y + (r - 0.5) * 0.3,
                // jumps between two levels (edges) with noise
                1 => (if r < 0.05 { -y.signum() } else { y.signum().max(0.0) * 2.0 - 1.0 }) * 3.0,
                // rows on the half: a value at a multiple of 1/4 gives half rows below
                2 => ((r * 16.0).floor() - 8.0) * 0.25,
                // gaps
                3 if r < 0.02 => f32::NAN,
                3 => (r - 0.5) * 6.0,
                // far outside the picture, infinite rows
                4 if r < 0.03 => f32::MAX * if r < 0.015 { 1.0 } else { -1.0 },
                4 => (r - 0.5) * 40.0,
                // rows beyond the bound of the planned version but finite
                5 if r < 0.03 => 4e29 * if r < 0.015 { 1.0 } else { -1.0 },
                5 => (r - 0.5) * 6.0,
                // segments that leave the picture inside a column (rows of up to +-840 at 56 a volt)
                6 => (r - 0.5) * 30.0,
                _ => y * 0.9 + (r - 0.5) * 2.0,
            };
            y
        })
        .collect()
}

// Break it catches: a planned version that differs from the reference in any span (a fraction taken from the wrong
// crossing, the entering or the leaving piece lost or put in the wrong column, a run's extremes rounded with the wrong
// rows, a column asked for or the first of a band dropped, a half row rounded another way, a column of the picture's
// edge missing), a gap, an infinite or a huge row that it does not hand to the reference, and a plan of points that
// skip columns that it does not hand over.
#[test]
fn the_planned_spans_are_the_reference_spans() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let (mut cases, mut planned_cases) = (0, 0);
    for step in [0.004f32, 0.07, 0.2844, 0.5, 0.99, 1.0, 1.7, 3.7, 40.0] {
        for x_start in [-30.5f32, -0.25, 0.0, 3.3] {
            for (cols, hi) in
                [((0, 1024), 456), ((100, 300), 456), ((0, 1), 456), ((7, 9), 40), ((30, 31), 1), ((0, 5), 0)]
            {
                for (kind, gain) in (0..8).flat_map(|k| [56.0f32, 1.0 / 3.0, 113.7].map(|g| (k, g))) {
                    let n = 40 + (rng.next() * 3000.0) as usize;
                    let xs = view(&mut rng, n, step, x_start);
                    let plan = plan_of(&xs);
                    let v = values(&mut rng, n, kind);
                    let rows = Rows { cy: hi as f32 / 2.0, offset: 0.13, k_y: gain };
                    let want = run(reference, &plan, &v, rows, cols, hi);
                    let got = run(planned, &plan, &v, rows, cols, hi);
                    assert!(
                        want == got,
                        "step {step} start {x_start} cols {cols:?} kind {kind} gain {gain}: {} spans vs {}, first apart at {:?}",
                        want.len(),
                        got.len(),
                        want.iter().zip(&got).position(|(p, q)| p != q)
                    );
                    cases += 1;
                    planned_cases += plan.runs.is_some() as usize;
                }
            }
        }
    }
    assert!(cases > 3000 && planned_cases > 1000, "{cases} cases, {planned_cases} on a plan");
}

// Break it catches: a plan that holds for points that go two columns at once, or for a column that is not finite
// (the planned version must be the reference there).
#[test]
fn a_plan_exists_only_where_every_crossing_goes_to_the_next_column() {
    assert!(plan_of(&[0.1, 0.9, 1.1, 2.5, 2.6]).runs.is_some());
    assert!(plan_of(&[0.1, 0.9, 2.1]).runs.is_none());
    assert!(plan_of(&[0.1, f32::INFINITY]).runs.is_none());
    assert!(plan_of(&[0.1, f32::NAN]).runs.is_none());
    assert!(plan_of(&[]).runs.is_none());
    let one = plan_of(&[4.5]);
    assert!(one.runs.is_some() && one.len() == 1);
    assert!(run(planned, &one, &[1.0], Rows { cy: 5.0, offset: 0.0, k_y: 1.0 }, (0, 9), 10).is_empty());
}

// Break it catches: a planned version that reads values of another length than its plan (a record of another number of
// points than the view's), or one that keeps rows of the call before.
#[test]
fn points_that_are_not_those_of_the_plan_take_the_reference() {
    let xs: Vec<f32> = (0..50).map(|k| k as f32 * 0.3).collect();
    let plan = plan_of(&xs);
    let rows = Rows { cy: 100.0, offset: 0.0, k_y: 3.0 };
    for n in [0usize, 1, 25, 49, 51] {
        let v: Vec<f32> = (0..n).map(|k| (k as f32 * 0.7).sin()).collect();
        assert_eq!(run(planned, &plan, &v, rows, (0, 20), 200), run(reference, &plan, &v, rows, (0, 20), 200), "{n}");
    }
    // two records in a row on one plan, the second flat: nothing of the first stays
    let a: Vec<f32> = (0..50).map(|k| (k as f32 * 0.7).sin()).collect();
    let _ = run(planned, &plan, &a, rows, (0, 20), 200);
    assert_eq!(
        run(planned, &plan, &[0.5; 50], rows, (0, 20), 200),
        run(reference, &plan, &[0.5; 50], rows, (0, 20), 200)
    );
}

// Break it catches: a picture without rows (or one row) that gets a span: the bound of the rows is `hi - 1`, which is
// -1 for no rows, so that nothing lies inside.
#[test]
fn a_picture_without_rows_has_no_spans() {
    let xs: Vec<f32> = (0..40).map(|k| k as f32 * 0.4).collect();
    let plan = plan_of(&xs);
    // every point on row 0
    let rows = Rows { cy: 0.0, offset: 0.0, k_y: 1.0 };
    let v = [0.0f32; 40];
    for f in [reference, planned] {
        assert!(run(f, &plan, &v, rows, (0, 20), 0).is_empty());
        assert_eq!(run(f, &plan, &v, rows, (0, 2), 1), [(0, 0, 0), (1, 0, 0)]);
    }
}
