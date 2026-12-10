// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The arithmetic on a channel's map that the drawers' sets go through: add (`add_map`), move (`move_map`: add and
//! zero the source) and clear (`clear_map`), each over blocks of `BLOCK` pixels, those without counts only read.

/// `dst` += `src`, saturating: one channel's map. A trace covers a small part of it: the blocks of `src` without
/// counts are only read, `dst` there not at all (a fold or a clear on a small core is memory-bound: the reads and
/// writes it leaves out are its time).
/// Returns the pixels of the blocks it added.
pub(super) fn add_map(dst: &mut [u16], src: &[u16]) -> u64 {
    let mut px = 0;
    for (d, s) in dst.chunks_mut(BLOCK).zip(src.chunks(BLOCK)) {
        if any_count(s) {
            for (x, y) in d.iter_mut().zip(s) {
                *x = x.saturating_add(*y);
            }
            px += d.len() as u64;
        }
    }
    px
}

/// `dst` += `src` as `add_map`, and the blocks of `src` with counts zeroed while they are in the cache: `src` is
/// clean afterwards.
pub(super) fn move_map(dst: &mut [u16], src: &mut [u16]) -> u64 {
    let mut px = 0;
    for (d, s) in dst.chunks_mut(BLOCK).zip(src.chunks_mut(BLOCK)) {
        if any_count(s) {
            for (x, y) in d.iter_mut().zip(s.iter_mut()) {
                *x = x.saturating_add(std::mem::take(y));
            }
            px += d.len() as u64;
        }
    }
    px
}

/// `m` cleared: only its blocks with counts are written.
pub(super) fn clear_map(m: &mut [u16]) {
    for b in m.chunks_mut(BLOCK) {
        if any_count(b) {
            b.fill(0);
        }
    }
}

/// Pixels of a block of `add_map` and `clear_map`: two cache lines.
pub(super) const BLOCK: usize = 64;

/// Whether block `b` holds a count.
pub(super) fn any_count(b: &[u16]) -> bool {
    b.iter().fold(0, |a, &x| a | x) != 0
}

#[cfg(test)]
mod tests;
