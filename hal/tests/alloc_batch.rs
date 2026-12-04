// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Allocation guards for batch read and decode, in their own binary for the counting allocator. The full read also
//! checks the requested slice at reader entry and the exact payload after compaction. These assertions detect logical
//! changes to those bytes, such as a prefill, without measuring elapsed time or counting stores.

use oos_hal::dho::bus::{DmaBuf, Recorder};
use oos_hal::dho::seq::{decode_volts, decode_volts_into, execute_bus, Step};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Counts allocations (and reallocations) of the current thread: the tests of this binary run in parallel threads.
struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

fn bump() {
    // after the thread's locals are gone (thread exit) there is nothing to count
    let _ = ALLOCS.try_with(|n| n.set(n.get() + 1));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        bump();
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        bump();
        System.alloc_zeroed(l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        bump();
        System.realloc(p, l, n)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
}

#[global_allocator]
static A: Counting = Counting;

/// Allocations of the current thread while `f` runs.
fn allocs<T>(f: impl FnOnce() -> T) -> (usize, T) {
    let before = ALLOCS.with(|n| n.get());
    let r = f();
    (ALLOCS.with(|n| n.get()) - before, r)
}

/// The C2H stream of the tests: hands out a fixed buffer, allocates nothing.
struct Mem<'a>(&'a [u8], usize);

impl std::io::Read for Mem<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let k = b.len().min(self.0.len() - self.1);
        b[..k].copy_from_slice(&self.0[self.1..self.1 + k]);
        self.1 += k;
        Ok(k)
    }
}

fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 % 251) as u8).collect()
}

const CAL: [(f64, f64); 4] = [(1.0, 0.0), (0.5, 0.1), (2.0, -0.3), (1.0, 0.0)];

#[test]
fn dma_buf_reads_allocate_nothing_after_the_first() {
    let data = bytes(4_000_000);
    let mut dma = DmaBuf::new();
    dma.read(&mut Mem(&data, 0), data.len(), |_, _| {}).unwrap();
    for n in [data.len(), 2816 * 1420, 1000] {
        let (k, _) = allocs(|| {
            dma.read(&mut Mem(&data, 0), n, |_, _| {}).unwrap();
        });
        assert_eq!(k, 0, "read of {} bytes", n);
    }
}

struct FullRead<'a> {
    stream: &'a [u8],
    seed: &'a [u8],
    destination: *const u8,
    calls: usize,
    seed_preserved: bool,
}

impl std::io::Read for FullRead<'_> {
    fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
        self.calls += 1;
        assert_eq!(self.calls, 1, "expected one full read");
        assert_eq!(dst.len(), self.stream.len(), "requested wire bytes");
        assert_eq!(dst.as_ptr(), self.destination, "destination moved before full read");
        self.seed_preserved = dst == self.seed;
        dst.copy_from_slice(self.stream);
        Ok(dst.len())
    }
}

#[test]
fn retained_full_read_preserves_seed_and_compacts_each_frame() {
    // Wire strides from the eight-byte alignment in docs/protocols/record-play.md, independent of production sizing.
    for (frame, frames, stride) in
        [(2816, 1420, 2816), (2500, 1600, 2504), (200_000, 20, 200_000), (4000, 1000, 4000), (8000, 500, 8000)]
    {
        let wire = frames * stride;
        let expected = bytes(frames * frame);
        let mut stream = vec![0xff; wire];
        for (slot, payload) in stream.chunks_exact_mut(stride).zip(expected.chunks_exact(frame)) {
            slot[..frame].copy_from_slice(payload);
        }
        let seed: Vec<_> = (0..wire).map(|i| 128 + (i % 126) as u8).collect();
        let warm = [Step::Read { frames: 1, frame: wire }];
        let steps = [Step::Read { frames, frame }];
        let (mut bar, mut dma) = (Recorder::default(), DmaBuf::new());
        // Seed the whole request once. Compaction replaces its payload prefix and leaves the wire tail in place.
        execute_bus(&warm, &mut bar, &mut Mem(&seed, 0), &mut dma, |_| {}).unwrap();
        let destination = dma.data().as_ptr();
        let mut compacted = stream.clone();
        compacted[..expected.len()].copy_from_slice(&expected);
        // Keep the three consecutive reads after compaction covered by the original allocation guard.
        for (index, seed) in [&seed, &compacted, &compacted, &compacted].into_iter().enumerate() {
            let mut reader = FullRead { stream: &stream, seed, destination, calls: 0, seed_preserved: false };
            let (count, result) = allocs(|| execute_bus(&steps, &mut bar, &mut reader, &mut dma, |_| {}));
            result.unwrap();
            assert_eq!(count, 0, "allocations for {frames} frames of {frame} bytes");
            assert_eq!(reader.calls, 1, "full read call count");
            assert_eq!(dma.data().as_ptr(), destination, "destination moved during compaction");
            assert_eq!(dma.data().len(), expected.len(), "compacted payload length");
            let mismatch = dma.data().iter().zip(&expected).position(|(actual, expected)| actual != expected);
            assert_eq!(mismatch, None, "compacted payload mismatch for {frame}-byte frames");
            assert!(reader.seed_preserved, "destination changed before full read {} of {frame}-byte frames", index + 1);
        }
    }
}

#[test]
fn decode_allocates_one_vector_per_enabled_channel() {
    for (mask, frame) in [(1u32, 2816usize), (0b0100, 200_000), (3, 4000), (0b1010, 4002), (0b0111, 8000), (0xf, 8000)]
    {
        let f = bytes(frame);
        decode_volts(&f, mask, CAL);
        let (k, out) = allocs(|| decode_volts(&f, mask, CAL));
        assert_eq!(k, mask.count_ones() as usize, "mask {:#x}", mask);
        assert_eq!(out.iter().filter(|v| !v.is_empty()).count(), mask.count_ones() as usize);
    }
}

#[test]
fn decode_into_kept_vectors_allocates_nothing_after_warm_up() {
    let mut out: [Vec<f32>; 4] = Default::default();
    for (mask, frame) in [(1u32, 2816usize), (1, 200_000), (3, 4000), (0xf, 8000)] {
        let f = bytes(frame);
        decode_volts_into(&f, mask, CAL, &mut out);
        for _ in 0..3 {
            let (k, _) = allocs(|| decode_volts_into(&f, mask, CAL, &mut out));
            assert_eq!(k, 0, "mask {:#x}, {} bytes", mask, frame);
        }
    }
}
