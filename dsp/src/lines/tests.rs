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

/// The spans of the runs of `plan` for the rows `y`: the hull's (when it applies to the plan and the rows) and those of
/// `spans`, the kernel before it.
fn hull_and_spans(plan: &Plan, y: &[f32], cols: (i32, i32), hi: i32) -> Option<(Vec<Span>, Vec<Span>)> {
    let runs = plan.runs.as_ref().filter(|r| r.hull > 0 && y.iter().all(|r| r.abs() <= HULL_BOUND))?;
    let mut fixed = y.to_vec();
    fixed.resize(HULL_POINTS, 0.0);
    let fixed: &[f32; HULL_POINTS] = fixed[..].try_into().unwrap();
    let (mut a, mut b) = (vec![(7, 7, 7)], vec![(7, 7, 7)]);
    match runs.hull {
        1..=4 => hull::<4>(runs, fixed, cols, hi, &mut a),
        5..=8 => hull::<8>(runs, fixed, cols, hi, &mut a),
        _ => return None,
    }
    spans(runs, y, cols, hi, &mut b);
    Some((a, b))
}

// Break it catches: a hull that differs from the pieces rounded one by one: a lone point of the last column taken as a
// piece, a piece outside the picture that widens the clipped hull, the end of an entering piece (`tb1`) left out, a
// half row that the hull rounds with a row of another piece, the column before a band not giving its entering piece,
// a run padded with a point of the next column, a span appended to what the caller had, or rows near `HULL_BOUND`
// that come apart. Points on and next to the column edges, rows on halves, runs of one to eight points, lone points
// at both ends, and rows up to the bound: the hull, the kernel before it (`spans`) and the reference agree.
#[test]
fn the_hull_of_a_column_is_its_pieces_rounded_one_by_one() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let (mut cases, mut hulls) = (0, 0);
    for layout in 0..7 {
        for (cols, hi) in [((0, 1024), 456), ((0, 64), 456), ((5, 40), 456), ((1, 2), 456), ((0, 64), 1), ((3, 30), 9)]
        {
            for kind in 0..6 {
                for _ in 0..6 {
                    let n = 1 + (rng.next() * 300.0) as usize;
                    // the columns of the points
                    let mut c = -1.0f32;
                    let xs: Vec<f32> = (0..n)
                        .map(|k| {
                            let r = rng.next();
                            c = match layout {
                                // a run of one to eight points a column
                                0 => k as f32 * 0.28,
                                1 => k as f32 * 0.13 - 1.5,
                                2 => k as f32 * 0.9,
                                // points on the column edges, and one unit of the last place below them
                                3 if r < 0.3 => c.floor() + 1.0,
                                3 if r < 0.6 => (c.floor() + 1.0).next_down(),
                                3 => c + 0.31,
                                // a lone point in the first and in the last column
                                4 if k == 1 || k + 1 == n => c.floor() + 1.5,
                                4 => c + 0.2 * r,
                                // far columns (a time base far from the record), still a column apart
                                5 => 2.0e6 + k as f32 * 0.25,
                                // runs of one point or eight
                                _ => {
                                    if r < 0.5 {
                                        c.floor() + 1.0 + 0.5
                                    } else {
                                        let next = c + 0.124;
                                        if next.floor() == c.floor() {
                                            next
                                        } else {
                                            c
                                        }
                                    }
                                }
                            };
                            c
                        })
                        .collect();
                    let plan = plan_of(&xs);
                    let v: Vec<f32> = (0..n)
                        .map(|k| {
                            let r = rng.next();
                            match kind {
                                // half rows (rows of 0.5 + an integer at the gain 1)
                                0 => (r * 40.0).floor() + 0.5,
                                // a flat line on a half row with steps of one row
                                1 => 100.5 + (k % 3) as f32,
                                // steep slopes leaving the picture inside a column
                                2 => (r - 0.5) * 2000.0,
                                // rows close to the bound of the hull, both signs
                                3 => (if r < 0.5 { 1.0 } else { -1.0 }) * (HULL_BOUND - 300.0 + r * 300.0),
                                // all above the picture, or all below
                                4 => -50.0 - r,
                                _ => 500.0 + r,
                            }
                        })
                        .collect();
                    // rows: centre 0, value + 0, gain -1 gives the row -v... take the row as the value itself
                    let rows = Rows { cy: 0.0, offset: 0.0, k_y: -1.0 };
                    let y: Vec<f32> = v.iter().map(|&x| rows.row(x)).collect();
                    let want = run(reference, &plan, &v, rows, cols, hi);
                    assert_eq!(
                        run(planned, &plan, &v, rows, cols, hi),
                        want,
                        "layout {layout} kind {kind} cols {cols:?}"
                    );
                    if let Some((h, s)) = hull_and_spans(&plan, &y, cols, hi) {
                        assert_eq!(h, s, "hull against spans: layout {layout} kind {kind} cols {cols:?} n {n}");
                        assert_eq!(h[1..], want[..], "hull against the reference: layout {layout} kind {kind}");
                        hulls += 1;
                    }
                    cases += 1;
                }
            }
        }
    }
    assert!(hulls * 2 > cases, "{hulls} of {cases} cases through the hull");
}

// Break it catches: the lone point of the last column taken as a piece of the hull. The entering piece ends at
// `y0 + (y1 - y0)`, which can lie a unit of the last place below a half row `y1`: rounded, one row below the point's.
#[test]
fn a_lone_point_in_the_last_column_is_no_piece() {
    let y1 = 100.5f32;
    let y0 = (1..10_000).map(|k| k as f32 * -0.0137).find(|&y0| y0 + (y1 - y0) < y1).expect("a rounding below");
    let rows = Rows { cy: 0.0, offset: 0.0, k_y: -1.0 };
    // a column of points, then the last point alone in the next column
    let plan = plan_of(&[0.1, 0.4, 0.7, 1.5]);
    let v = [y0, y0, y0, y1];
    let want = run(reference, &plan, &v, rows, (0, 9), 456);
    assert_eq!(want.last().map(|s| (s.0, s.2)), Some((1, 100)), "the entering piece ends a row below the point");
    assert_eq!(run(planned, &plan, &v, rows, (0, 9), 456), want);
}

// Break it catches: a hull taken where its rounding no longer holds: rows beyond `HULL_BOUND`, a plan of
// `HULL_POINTS` points or more (the mask would wrap), or runs longer than the widest hull.
#[test]
fn the_hull_keeps_to_its_bounds() {
    let rows = Rows { cy: 0.0, offset: 0.0, k_y: -1.0 };
    let plan = plan_of(&(0..100).map(|k| k as f32 * 0.3).collect::<Vec<_>>());
    assert!(plan.runs.as_ref().unwrap().hull == 4);
    let far: Vec<f32> = (0..100).map(|k| if k == 50 { HULL_BOUND * 2.0 } else { 3.0 }).collect();
    assert_eq!(run(planned, &plan, &far, rows, (0, 40), 456), run(reference, &plan, &far, rows, (0, 40), 456));
    let y: Vec<f32> = far.iter().map(|&x| rows.row(x)).collect();
    assert!(hull_and_spans(&plan, &y, (0, 40), 456).is_none());
    let many = plan_of(&(0..HULL_POINTS).map(|k| k as f32 * 0.3).collect::<Vec<_>>());
    assert_eq!(many.runs.as_ref().unwrap().hull, 0);
    let less = plan_of(&(0..HULL_POINTS - 1).map(|k| k as f32 * 0.3).collect::<Vec<_>>());
    assert_eq!(less.runs.as_ref().unwrap().hull, 4);
    // twelve points a column: no hull of that width, `spans` draws it
    let dense = plan_of(&(0..300).map(|k| k as f32 / 12.0).collect::<Vec<_>>());
    assert_eq!(dense.runs.as_ref().unwrap().hull, 12);
    let v: Vec<f32> = (0..300).map(|k| (k as f32 * 0.37).sin() * 30.0 - 100.0).collect();
    assert_eq!(run(planned, &dense, &v, rows, (0, 40), 456), run(reference, &dense, &v, rows, (0, 40), 456));
}

// Break it catches: a crossing whose fractions are NaN taken by the hull. Columns whose floors are not those of the
// points (two points at column 5.0, floors 4 and 5) make `1 / (x1 - x0)` infinite and `tb0` and `ta1` NaN, with the
// same bits; compared by their bits they passed `hull_fits`, and the hull drew a span the reference does not have.
#[test]
fn a_crossing_with_nan_fractions_takes_the_reference() {
    let rows = Rows { cy: 0.0, offset: 0.0, k_y: -1.0 };
    let cases: [(&[f32], &[i32], &[f32]); 2] = [
        (&[5.0, 5.0], &[4, 5], &[100.0, 120.0]),
        // the same crossing between runs of two points, the infinite `inv` once in a longer line
        (&[4.5, 5.0, 5.0, 5.5], &[4, 4, 5, 5], &[90.0, 100.0, 120.0, 110.0]),
    ];
    for (xs, cols, v) in cases {
        let plan = Plan::new(xs, cols);
        let runs = plan.runs.as_ref().expect("every crossing goes to the next column");
        assert!(runs.cross.iter().any(|c| c.tb0.is_nan() && c.ta1.is_nan()), "NaN fractions: {xs:?}");
        assert_eq!(runs.hull, 0, "no hull over NaN fractions: {xs:?}");
        let want = run(reference, &plan, v, rows, (0, 9), 456);
        assert_eq!(run(planned, &plan, v, rows, (0, 9), 456), want, "{xs:?}");
    }
    let one = Plan::new(&[5.0, 5.0], &[4, 5]);
    assert_eq!(run(reference, &one, &[100.0, 120.0], rows, (0, 9), 456), [(4, 0, 100)]);
}
