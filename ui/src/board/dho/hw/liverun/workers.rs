// SPDX-License-Identifier: GPL-2.0-or-later

//! The live run with the real deposit workers (drawpipe.rs; draw-pipeline plan, step 3c): the acquisition loop against
//! the simulated unit feeds the pipe itself, not the stand-in of `Act::Deposit`. The pipe has no worker thread here:
//! the test holds each batch as a worker would until its frames are all claimed (`Pipe::feed_held`), and the loop
//! draws them while it waits (`Workers::help`), so everything runs on one thread and the pictures are the same at every
//! run. Before each batch the screen's step takes what is published (`Pipe::merge`): batches whole, behind the barrier.
//! With `OOS_LIVE_OUT` set the case writes its file as the other cases do, with a line per step and the sums of the
//! picture, so `tools/compare-base.sh` compares the pictures the workers publish against the base's.

use super::{ch, frame_line, run_case, tdiv, Case, Ran, BASE};
use crate::board::pipe::{Feed, Helper, Workers};
use crate::drawpipe::{Held, Pipe};
use crate::model::*;
use crate::wave::{Phosphor, Renew};
use std::sync::Mutex;

/// The screen's picture size in these cases.
const W: usize = 970;
const H: usize = 448;

/// The cases with the real workers, each with the workers accepting from its start.
const CASES: &[Case] = &[
    Case { name: "pipe-workers-ch1-1us", model: |m| (ch(m, &[0]), tdiv(m, 1e-6)).0, passes: 16, ..BASE },
    Case {
        name: "pipe-workers-ch1-ch2-lines-1us",
        model: |m| (ch(m, &[0, 1]), tdiv(m, 1e-6), lines(m)).0,
        passes: 16,
        ..BASE
    },
    Case { name: "pipe-workers-ch1-sparse-5ns", model: |m| (ch(m, &[0]), tdiv(m, 5e-9)).0, passes: 16, ..BASE },
];

/// Lines, not Dots (the model's default).
fn lines(m: &mut Model) {
    m.dots = Dots::Off;
}

/// The real pipe as the loop's workers, the batches it holds, the screen's picture and steps, and the reference
/// picture: every frame fed, drawn one by one (`drawpipe::draw_frame`, the serial reference adapter, ADR 0098).
struct Real {
    pipe: &'static Pipe,
    m: Model,
    state: Mutex<State>,
}

struct State {
    held: std::collections::VecDeque<Held>,
    ph: Phosphor,
    reference: Phosphor,
    edges: [u64; 4],
    off: (f64, f64),
    /// a line per screen step that merged something
    steps: Vec<String>,
    /// per batch fed, in order: the number (`Frame::seq`) of its newest record where the workers take it with the batch
    newest: Vec<Option<u64>>,
    fed: u64,
    merged: u64,
}

impl Real {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The batches whose frames are all claimed let go: the last drawer completes each.
    fn release_claimed(&self) {
        let mut s = self.state();
        while s.held.front().is_some_and(Held::claimed) {
            s.held.pop_front();
        }
    }

    /// The screen's step: what is published, merged into the picture held (infinite persistence).
    fn step(&self) {
        let s = &mut *self.state();
        let d = self.pipe.merge(&mut s.ph, None, &mut Renew::Keep, &mut s.edges, &mut s.off);
        if d.frames > 0 {
            s.merged += d.frames;
            s.steps.push(format!("step {} merged {} triggered {} px {}", s.steps.len(), d.frames, d.triggered, d.px));
        }
    }

    /// After the run: the rest drawn by the thread, every batch let go, the last step.
    fn drain(&self) {
        let mut h = Helper::default();
        while Workers::help(self.pipe, &mut h) {
            self.release_claimed();
        }
        Workers::help_done(self.pipe, &mut h);
        self.release_claimed();
        self.step();
    }
}

impl Workers for Real {
    fn accepting(&self) -> bool {
        self.pipe.accepting()
    }
    fn admits_newest(&self, f: &crate::board::Frame) -> Option<u64> {
        self.pipe.admits_newest(f)
    }
    fn admit(&self, ask: crate::board::pipe::Ask) -> Option<(u32, crate::board::pipe::Reservation)> {
        Workers::admit(self.pipe, ask)
    }
    fn blocked(&self) {
        Workers::blocked(self.pipe)
    }
    fn lent(&self) -> usize {
        self.pipe.lent()
    }
    fn teardown(&self) -> Result<(), usize> {
        self.pipe.teardown()
    }
    fn retain(&self) -> crate::board::pipe::Retain {
        Workers::retain(self.pipe)
    }
    fn take_buffer(&self) -> Option<Box<dyn std::any::Any + Send>> {
        self.pipe.take_buffer()
    }
    fn feed(&self, b: Feed) {
        self.step();
        // the reference: the frames the workers take, each drawn alone
        let end = b.raw.bytes().len().checked_div(b.fb).map_or(0, |n| b.frames.min(n));
        let mut f = crate::board::Frame::default();
        let mut s = self.state();
        let taken = b.first.min(end)..end;
        s.newest.push(b.newest.filter(|(i, _)| taken.contains(i)).map(|(i, _)| b.seq0 + i as u64));
        for i in taken {
            (b.decode)(&b.raw.bytes()[i * b.fb..(i + 1) * b.fb], &mut f);
            crate::drawpipe::draw_frame(&mut s.reference, &self.m, &f, None);
            s.fed += 1;
        }
        if let Some(h) = self.pipe.feed_held(b) {
            s.held.push_back(h);
        }
    }
    fn help(&self, h: &mut Helper) -> bool {
        let drew = Workers::help(self.pipe, h);
        self.release_claimed();
        drew
    }
    fn help_done(&self, h: &mut Helper) {
        Workers::help_done(self.pipe, h);
        self.release_claimed();
    }
}

/// FNV-1a of a map.
fn sum(map: &[u16]) -> u64 {
    map.iter()
        .flat_map(|x| x.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

// Break it catches (draw-pipeline plan, step 3c): a batch of the loop published in parts or twice, a frame the workers
// leave out or draw under another mapping, a newest record drawn outside its batch, or a picture of the barrier that is
// not the one of each frame drawn alone; through tools/compare-base.sh, any change of the pictures the real workers
// publish for the loop's batches.
#[test]
fn the_real_workers_publish_the_loop_s_batches_whole() {
    let dir = std::env::var_os("OOS_LIVE_OUT").map(std::path::PathBuf::from);
    for case in CASES {
        // the loop counts into the pipeline's counters (the screen's of the other tests too): the pipe counts there
        let pipe = crate::drawpipe::start_held(crate::board::pipe::counters());
        let mut m = Model::default();
        (case.model)(&mut m);
        pipe.set_view(Some(&m), W, H);
        let state = State {
            held: Default::default(),
            ph: Phosphor::new(W, H),
            reference: Phosphor::new(W, H),
            edges: [0; 4],
            off: (0.0, 0.0),
            steps: Vec::new(),
            newest: Vec::new(),
            fed: 0,
            merged: 0,
        };
        let real: &'static Real = Box::leak(Box::new(Real { pipe, m: m.clone(), state: Mutex::new(state) }));
        let _workers = crate::board::pipe::stand_in(real);
        let Ran { trace, frames, .. } = run_case(case);
        real.drain();
        let s = real.state();
        let on: Vec<usize> = (0..NCH).filter(|&c| m.ch[c].on).collect();
        if let Some(d) = &dir {
            std::fs::create_dir_all(d).expect("OOS_LIVE_OUT is a folder");
            let mut text = format!("# {}\n{}", case.name, trace);
            for f in &frames {
                text += &frame_line(f);
                text.push('\n');
            }
            for l in &s.steps {
                text += l;
                text.push('\n');
            }
            for &c in &on {
                text += &format!("picture CH{} sum {:016x}\n", c + 1, sum(&s.ph.map[c]));
            }
            text += &format!("edges {:?} fed {} merged {}\n", s.edges, s.fed, s.merged);
            std::fs::write(d.join(format!("{}.txt", case.name)), text).expect("write the case's file");
        }
        let name = case.name;
        assert!(s.fed > 0 && s.steps.len() > 1, "{}: {} frames fed in {} steps", name, s.fed, s.steps.len());
        assert_eq!(s.merged, s.fed, "{}: every frame fed is merged once", name);
        assert!(s.held.is_empty(), "{}: a batch still held", name);
        for &c in &on {
            assert!(s.ph.map[c] == s.reference.map[c], "{}: CH{} is not the picture of each frame drawn", name, c + 1);
            assert!(s.ph.map[c].iter().any(|&x| x > 0), "{}: CH{} drew nothing", name, c + 1);
        }
        // each batch's newest record went with it, and its copy for the screen's readers, no other, is marked drawn
        let drawn: Vec<Option<u64>> = frames.iter().filter(|f| f.drawn).map(|f| Some(f.seq)).collect();
        assert_eq!(s.newest, drawn, "{}: not one drawn newest record per batch", name);
    }
}
