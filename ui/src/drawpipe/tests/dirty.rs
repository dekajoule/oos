// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The dirty fold (draw-pipeline plan, step 5): the drawing reports the rows it adds to, and the folds, the merge,
//! the bands put together and the clear of a set for reuse go over those rows only. The pictures stay those of
//! `draw_frame` on every frame; a set or band reused never carries counts of a batch before.

use super::zoom::{view, zoom_of};
use super::*;

/// The rows of `map` (`w` wide) that hold counts: from the first to the last.
fn held(map: &[u16], w: usize) -> Range<usize> {
    let rows: Vec<usize> = map.chunks(w).enumerate().filter(|(_, r)| any_count(r)).map(|(i, _)| i).collect();
    rows.first().map_or(0..0, |&a| a..rows[rows.len() - 1] + 1)
}

/// A signal around `off` volts: a sine of `amp` volts, with noise on every sample when `noisy`.
fn around(off: f64, amp: f64, noisy: bool) -> impl Fn(usize, usize, usize) -> f64 {
    move |k, c, i| {
        let ph = (i as f64 + (k % 7) as f64 * 0.13) / 400.0 * (1.0 + c as f64 * 0.5);
        let noise = if noisy { 0.1 * (((i * 7919 + k * 31 + c * 17) % 211) as f64 / 211.0 - 0.5) } else { 0.0 };
        off + amp * (ph * std::f64::consts::TAU).sin() + noise
    }
}

// Break it catches: a kernel that adds to a row it does not report (a set reused would carry its counts into the
// next picture), or reports every row where it knows its own (the fold would cost what it did before): the lines from
// the codes and decoded report exactly the rows they drew, and so do sparse frames, lines and Dots (`draw_trace`); the
// Dots from the codes the rows of their extremes, which hold the rows drawn and are those of a trace inside the
// picture; the decoded Dots every row.
#[test]
fn the_drawing_reports_the_rows_it_adds_to() {
    for (w, h) in [(970, 448), (640, 200)] {
        for (mask, n, tdiv) in [(1u32, 100_000u32, 1e-5), (3, 70_312, 1e-5), (15, 30_000, 1e-5), (1, 3_000, 1e-8)] {
            for (name, off, amp, noisy) in
                [("small", 0.3, 0.2, false), ("noisy", -0.4, 0.9, true), ("clipped", 0.0, 6.0, false)]
            {
                let (bytes, fb, s, p) = frames_of(mask, n, 3, &around(off, amp, noisy));
                for dots in [false, true] {
                    let m = view(tdiv, mask, dots);
                    let at = format!("{w}x{h} mask {mask:#x} {n} pt {name} dots {dots}");
                    let (mut pc, mut pd) = (Phosphor::new(w, h), Phosphor::new(w, h));
                    let (mut rc, mut rd) = ([Rows::default(); NCH], [Rows::default(); NCH]);
                    let (mut fc, mut sparse) = (Frame::default(), false);
                    for chunk in bytes.chunks_exact(fb) {
                        let f = crate::board::dho::hw::decode(chunk, &s, &p, 0);
                        draw_rows(&mut pd, &m, &f, None, &mut rd);
                        let lay = crate::board::dho::hw::codes_into(chunk, &s, &p, 0, &mut fc).expect("a codes view");
                        sparse |= codes_rows(&mut pc, &m, &fc, (chunk, &lay), None, &mut rc).is_none();
                    }
                    for c in (0..NCH).filter(|&c| m.ch[c].on) {
                        let (cd, cc) = (held(&pd.map[c], w), held(&pc.map[c], w));
                        assert!(!cd.is_empty(), "{at}: CH{} drew nothing", c + 1);
                        if sparse {
                            // the sparse path (not from the codes): the rows it drew
                            assert_eq!((rd[c].range(), rc[c]), (cd, Rows::default()), "{at}: CH{}", c + 1);
                        } else {
                            let r = rc[c].range();
                            assert!(r.start <= cc.start && cc.end <= r.end, "{at}: CH{} {r:?} misses {cc:?}", c + 1);
                            // the Dots' extremes off the picture (clipped) widen their rows to its edge
                            if !dots || name != "clipped" {
                                assert_eq!(r, cc, "{at}: CH{} from the codes", c + 1);
                            }
                            let want = if dots { 0..h } else { cd };
                            assert_eq!(rd[c].range(), want, "{at}: CH{} decoded", c + 1);
                        }
                    }
                    for c in (0..NCH).filter(|&c| !m.ch[c].on) {
                        assert!(rc[c].is_empty() && rd[c].is_empty(), "{at}: CH{} is off", c + 1);
                        assert!(!any_count(&pc.map[c]) && !any_count(&pd.map[c]), "{at}: CH{} is off", c + 1);
                    }
                }
            }
        }
    }
}

/// Feeds a batch of `bytes` and waits until it is whole and published, the helper drawing too.
fn feed_whole(pipe: &Pipe, (bytes, fb, s, p): (&[u8], usize, &Settings, &hz::Params), frames: usize) {
    let (cs, cp) = (s.clone(), *p);
    let codes: CodesInto =
        Arc::new(move |c: &[u8], f: &mut Frame| crate::board::dho::hw::codes_into(c, &cs, &cp, 0, f));
    let mut hp = Helper::default();
    let b = pipe.feed_codes(Box::new(Bytes(bytes.to_vec())), fb, 0, frames, 0, dec(s, p), Some(codes));
    while pipe.help(&mut hp) {}
    drop(b);
    settle(pipe);
    pipe.help_done(&mut hp);
}

/// `a` += `b`, saturating, every channel.
fn add_into(a: &mut Phosphor, b: &Phosphor) {
    for c in 0..NCH {
        a.map[c].iter_mut().zip(&b.map[c]).for_each(|(x, &y)| *x = x.saturating_add(y));
    }
}

// Break it catches: a set, a batch's bands or the screen's picture given back reused with counts left outside the rows
// the fold clears (a trace moving to other rows between batches, the frame loop's own drawing on the screen's picture),
// or a merge that adds only part of a batch's rows: lines in bands and Dots in the drawers' own sets, the zoom picture,
// the helper alone and 2 and 4 workers, minimum and infinite persistence.
#[test]
fn a_reused_set_carries_no_counts_of_the_batches_before() {
    let ((w, h), (zw, zh)) = ((970, 448), (970, 200));
    let (mask, n, frames) = (3u32, 70_312u32, 6);
    let offsets = [0.6, -0.5, 0.1, -0.9, 0.6];
    let batches: Vec<_> = offsets.iter().map(|&o| frames_of(mask, n, frames, &around(o, 0.15, true))).collect();
    for (workers, dots, zoom) in
        [(0, false, false), (2, false, false), (4, false, true), (2, true, false), (4, true, true)]
    {
        for persist in [Renew::Clear, Renew::Keep] {
            let at = format!("workers {workers} dots {dots} zoom {zoom} {persist:?}");
            let m = view(1e-5, mask, dots);
            let zm = zoom_of(&m, 2e-6, 1e-6);
            let pipe = Pipe::start(workers, false, fresh());
            pipe.set_view_zoom(Some(&m), w, h, zoom.then_some((&zm, zw, zh)));
            let (mut ph, mut phz) = (Phosphor::new(w, h), Phosphor::new(zw, zh));
            let (mut want, mut wantz) = (Phosphor::new(w, h), Phosphor::new(zw, zh));
            for (j, (bytes, fb, s, p)) in batches.iter().enumerate() {
                feed_whole(&pipe, (bytes, *fb, s, p), frames);
                if j == 1 {
                    // the frame loop's own drawing, in a row no batch reaches: given back with the picture under
                    // minimum persistence, kept under infinite persistence
                    ph.map[0][(h - 1) * w + 5] += 7;
                    want.map[0][(h - 1) * w + 5] += 7;
                }
                let mut renew = persist;
                let got = pipe.merge(&mut ph, zoom.then_some(&mut phz), &mut renew, &mut [0; 4], &mut (0.0, 0.0));
                assert_eq!(got.frames, frames as u64, "{at}: batch {j}");
                let one = reference(bytes, *fb, s, p, &m, w, h).0;
                let onez = reference(bytes, *fb, s, p, &zm, zw, zh).0;
                if persist == Renew::Clear {
                    (want, wantz) = (one, onez);
                } else {
                    add_into(&mut want, &one);
                    add_into(&mut wantz, &onez);
                }
                for c in 0..NCH {
                    assert!(ph.map[c] == want.map[c], "{at}: batch {j} CH{}", c + 1);
                    assert!(!zoom || phz.map[c] == wantz.map[c], "{at}: batch {j} zoom CH{}", c + 1);
                }
            }
            assert_eq!(pipe.pool.ledger().charged(Owner::Contribution), 0, "{at}: every charge back");
        }
    }
}

// Break it catches: a sparse frame (the sparse path, lines and Dots) or one drawn as its record (High res, pairs) that
// adds to rows it does not report, so a set reused carries its counts into the next picture: four channels at 5 ns/div
// whose traces move between batches, the helper alone and 2 and 4 workers.
#[test]
fn sparse_and_record_frames_fold_only_the_rows_they_drew() {
    let (w, h) = (970, 448);
    let (mask, n, frames) = (15u32, 1_000u32, 6);
    let offsets = [0.6, -0.5, 0.1, -0.9, 0.6];
    let batches: Vec<_> = offsets.iter().map(|&o| frames_of(mask, n, frames, &around(o, 0.15, true))).collect();
    for (workers, dots, hires) in [(0, false, false), (2, false, true), (4, false, false), (2, true, false)] {
        let at = format!("workers {workers} dots {dots} hires {hires}");
        let mut m = view(5e-9, mask, dots);
        if hires {
            m.acq = AcqMode::HiRes;
        }
        let pipe = Pipe::start(workers, false, fresh());
        pipe.set_view(Some(&m), w, h);
        let mut ph = Phosphor::new(w, h);
        for (j, (bytes, fb, s, p)) in batches.iter().enumerate() {
            // the rows reported are those drawn (the first frame on a picture of its own)
            let (mut one, mut rows) = (Phosphor::new(w, h), [Rows::default(); NCH]);
            draw_rows(&mut one, &m, &crate::board::dho::hw::decode(&bytes[..*fb], s, p, 0), None, &mut rows);
            for c in 0..NCH {
                assert_eq!(rows[c].range(), held(&one.map[c], w), "{at}: batch {j} CH{} rows", c + 1);
            }
            feed_whole(&pipe, (bytes, *fb, s, p), frames);
            let got = pipe.merge(&mut ph, None, &mut Renew::Clear, &mut [0; 4], &mut (0.0, 0.0));
            assert_eq!(got.frames, frames as u64, "{at}: batch {j}");
            let want = reference(bytes, *fb, s, p, &m, w, h).0;
            for c in 0..NCH {
                assert!(ph.map[c] == want.map[c], "{at}: batch {j} CH{}", c + 1);
            }
        }
    }
}

// Break it catches: the sets of a view, of a STOP or of the software Average reused under the next one with counts
// the fold left: a view change with the same picture size (the old batch left out, its set cleared for the new
// view), a batch committed at the STOP and not drawn, a batch drawn in the Average (runs, no maps) before the view
// returns to lines or Dots.
#[test]
fn a_view_change_a_stop_and_the_average_leave_no_counts_behind() {
    let (w, h) = (970, 448);
    let (mask, n, frames) = (1u32, 100_000u32, 5);
    let high = frames_of(mask, n, frames, &around(1.5, 0.3, true));
    let low = frames_of(mask, n, frames, &around(-1.5, 0.3, true));
    let batch = |b: &(Vec<u8>, usize, Settings, hz::Params)| (b.0.clone(), b.1, b.2.clone(), b.3);
    for (workers, dots) in [(0, false), (2, false), (2, true)] {
        let at = format!("workers {workers} dots {dots}");
        let a = view(1e-5, mask, dots);
        let mut b = a.clone();
        b.ch[0].offset = 0.25;
        let mut avg = a.clone();
        (avg.acq, avg.avg_count) = (AcqMode::Average, 16);
        let pipe = Pipe::start(workers, false, fresh());
        let mut ph = Phosphor::new(w, h);
        let check = |m: &Model, what: &str, ph: &mut Phosphor| {
            let (bytes, fb, s, p) = batch(&low);
            pipe.set_view(Some(m), w, h);
            feed_whole(&pipe, (&bytes, fb, &s, &p), frames);
            let got = pipe.merge(ph, None, &mut Renew::Clear, &mut [0; 4], &mut (0.0, 0.0));
            assert_eq!(got.frames, frames as u64, "{at} after {what}");
            let want = reference(&bytes, fb, &s, &p, m, w, h).0;
            assert!(ph.map[0] == want.map[0], "{at}: counts left after {what}");
        };
        // a view change with the same size: the batch of the old view left out, its set cleared
        let (bytes, fb, s, p) = batch(&high);
        pipe.set_view(Some(&a), w, h);
        feed_whole(&pipe, (&bytes, fb, &s, &p), frames);
        check(&b, "a view change", &mut ph);
        // a STOP: the batch committed, not drawn
        pipe.set_view(Some(&a), w, h);
        feed_whole(&pipe, (&bytes, fb, &s, &p), frames);
        assert_eq!(pipe.commit_stopped(&mut [0; 4], &mut (0.0, 0.0)).frames, frames as u64, "{at}: STOP");
        check(&a, "a STOP", &mut ph);
        // the software Average: runs, no maps (folded by the workers only, not by the helper)
        if workers > 0 {
            pipe.set_view(Some(&avg), w, h);
            feed_whole(&pipe, (&bytes, fb, &s, &p), frames);
            assert_eq!(pipe.take_average().iter().map(|r| r.frames).sum::<usize>(), frames, "{at}: Average");
            check(&b, "the Average", &mut ph);
        }
    }
}

// Break it catches: a fold that moves a set's counts but not the rows they are in (`Acc::add`: the batch published
// into the set for the screen, a drawer's set staged into another's), so a merge adds only part of what is held: two
// batches at different rows held for one merge, lines in bands and Dots in the drawers' own sets, with the zoom, under
// minimum persistence (the picture swapped in whole) and infinite persistence (added over the rows of the set).
#[test]
fn batches_held_for_one_merge_keep_their_rows() {
    let ((w, h), (zw, zh)) = ((970, 448), (970, 200));
    let (mask, n, frames) = (3u32, 70_312u32, 6);
    let batches: Vec<_> = [0.6, -0.9].iter().map(|&o| frames_of(mask, n, frames, &around(o, 0.15, true))).collect();
    let views = [(0, false), (2, false), (0, true), (4, true)];
    for ((workers, dots), persist) in views.into_iter().flat_map(|v| [(v, Renew::Clear), (v, Renew::Keep)]) {
        let at = format!("workers {workers} dots {dots} {persist:?}");
        let m = view(1e-5, mask, dots);
        let zm = zoom_of(&m, 2e-6, 1e-6);
        let pipe = Pipe::start(workers, false, fresh());
        pipe.set_view_zoom(Some(&m), w, h, Some((&zm, zw, zh)));
        let (mut want, mut wantz) = (Phosphor::new(w, h), Phosphor::new(zw, zh));
        for (bytes, fb, s, p) in &batches {
            feed_whole(&pipe, (bytes, *fb, s, p), frames);
            add_into(&mut want, &reference(bytes, *fb, s, p, &m, w, h).0);
            add_into(&mut wantz, &reference(bytes, *fb, s, p, &zm, zw, zh).0);
        }
        let (mut ph, mut phz) = (Phosphor::new(w, h), Phosphor::new(zw, zh));
        let got = pipe.merge(&mut ph, Some(&mut phz), &mut { persist }, &mut [0; 4], &mut (0.0, 0.0));
        assert_eq!(got.frames, 2 * frames as u64, "{at}: both batches in one merge");
        for c in 0..NCH {
            assert!(ph.map[c] == want.map[c], "{at}: CH{}", c + 1);
            assert!(phz.map[c] == wantz.map[c], "{at}: zoom CH{}", c + 1);
        }
    }
}

/// The fold cost per batch on the host: a batch's maps added into another set and that set cleared for reuse, over
/// every block (`add_map`, `clear_map`, the passes before step 5) against over the rows the batch drew (`add_rows`,
/// `clear_rows`), four channels 970 x 448. A sparse trace (a sine of 0.2 V, 1 V/div) covers about 6 % of the rows, a
/// sine of 0.9 V about a quarter; a noisy clipped one every row, the worst case, where the dirty fold must cost what
/// the passes did. Prints the ratios; host (M1 Pro): 0.11, 0.37 and 0.99. Run by tools/perf-guard.sh.
#[test]
#[ignore]
fn perf_guard_dirty_fold() {
    let (w, h) = (970, 448);
    let m = view(1e-5, 15, false);
    let mut worst: f64 = 0.0;
    for (name, amp, bound) in [("sparse", 0.2, 0.5), ("full", 0.9, 0.85), ("clipped", 6.0, 1.15)] {
        let (bytes, fb, s, p) = frames_of(15, 30_000, 16, &around(0.0, amp, true));
        let drawn = reference(&bytes, fb, &s, &p, &m, w, h).0;
        let rows: [Rows; NCH] = std::array::from_fn(|c| {
            let mut r = Rows::default();
            r.add(held(&drawn.map[c], w));
            r
        });
        // a set added into another and cleared: zero again after every call
        let (mut sa, mut sb) = (Phosphor::new(w, h), Phosphor::new(w, h));
        let (old, new) = crate::perfguard::best_pair(
            crate::perfguard::ROUNDS,
            20,
            || {
                for c in 0..NCH {
                    std::hint::black_box(add_map(&mut sa.map[c], &drawn.map[c]));
                    clear_map(&mut sa.map[c]);
                }
            },
            || {
                for c in 0..NCH {
                    std::hint::black_box(add_rows(&mut sb.map[c], &drawn.map[c], rows[c], w));
                    fold::clear_rows(&mut sb.map[c], rows[c], w);
                }
            },
        );
        let r = new.as_secs_f64() / old.as_secs_f64();
        let covered: usize = rows.iter().map(|r| r.range().len()).sum();
        println!(
            "dirty fold, 4 ch {name}: {:.0} % of the rows; every block {:?}, the rows drawn {:?} (ratio {:.2})",
            100.0 * covered as f64 / (NCH * h) as f64,
            old,
            new,
            r
        );
        assert!(r <= bound, "{name}: the dirty fold must cost less than every block: ratio {r:.2} > {bound}");
        worst = worst.max(r);
    }
    println!("worst ratio {worst:.2}");
}

/// What the Dots' rows bound (`fold::dots_rows`, one vector pass over the read-out for all channels) costs against
/// the Dots drawn from the codes (`draw_frame_codes`, which includes it): noisy Dots at the bench's 1 us and 10 us
/// views, one and four channels. Prints the shares; host (M1 Pro): 4 to 9 %. Run by tools/perf-guard.sh.
#[test]
#[ignore]
fn perf_guard_dots_rows_bound() {
    let (w, h) = (970, 448);
    for (mask, n, tdiv) in [(1u32, 12_512u32, 1e-6), (15, 3_128, 1e-6), (1, 100_000, 1e-5), (15, 30_000, 1e-5)] {
        let m = view(tdiv, mask, true);
        let frames = (2_000_000 / (n as usize * 2 * hz::ratio(mask) as usize)).clamp(4, 100);
        let (bytes, fb, s, p) = frames_of(mask, n, frames, &around(0.0, 0.9, true));
        let mut f = Frame::default();
        let lays: Vec<_> = bytes
            .chunks_exact(fb)
            .map(|c| crate::board::dho::hw::codes_into(c, &s, &p, 0, &mut f).expect("a codes view"))
            .collect();
        let mut ph = Phosphor::new(w, h);
        let (draw, bound) = crate::perfguard::best_pair(
            crate::perfguard::ROUNDS,
            1,
            || {
                for (chunk, lay) in bytes.chunks_exact(fb).zip(&lays) {
                    std::hint::black_box(draw_frame_codes(&mut ph, &m, &f, chunk, lay, None));
                }
            },
            || {
                for (chunk, lay) in bytes.chunks_exact(fb).zip(&lays) {
                    let lanes = std::array::from_fn(|c| {
                        let map = screen_map(&m, w, h, c, 0.25, 0.0);
                        m.ch[c].on.then(|| crate::fastdraw::Lane { codes: lay.channel(chunk, c), map })
                    });
                    std::hint::black_box(fold::dots_rows(&lanes, h));
                }
            },
        );
        let r = bound.as_secs_f64() / draw.as_secs_f64();
        println!(
            "dots rows bound mask {mask:#x} {n} pt: {:?} of {:?} a frame ({:.0} %)",
            bound / frames as u32,
            draw / frames as u32,
            100.0 * r
        );
        assert!(r <= 0.1, "mask {mask:#x} {n} pt: the rows bound costs {:.0} % of the Dots", 100.0 * r);
    }
}
