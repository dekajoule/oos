// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The aging of a picture's hit counts (one `u16` a pixel, a channel's map): the decay of timed persistence and the
//! halving before the counts saturate (ADR 0083). `decay` and `halve` are the portable references, one pixel at a
//! time; they check every count before they write it, and that check keeps them scalar. `decay_lit` and `halve_lit`
//! give the same counts bit for bit: they go over blocks of `BLOCK` counts, pass a block that holds none after one
//! check of the whole block, and change a block that holds some without a check per pixel, so the compiler vectorises
//! both loops. A trace covers a small part of a picture, and the maps of channels that are off hold nothing: most
//! blocks are only read.

/// Counts of a block of `decay_lit` and `halve_lit`: two cache lines.
pub const BLOCK: usize = 64;

/// Every count multiplied by `k` / 65536 and rounded down; a `k` of 65536 or more leaves the counts as they are.
pub fn decay(map: &mut [u16], k: u32) {
    if k >= 65536 {
        return;
    }
    for x in map.iter_mut() {
        if *x != 0 {
            *x = ((*x as u32 * k) >> 16) as u16;
        }
    }
}

/// Every count halved, a count that was not zero kept at least 1 (rare hits survive).
pub fn halve(map: &mut [u16]) {
    for x in map.iter_mut() {
        if *x != 0 {
            *x = (*x >> 1).max(1);
        }
    }
}

/// `decay` over the blocks that hold a count. Returns the counts of the blocks it changed.
pub fn decay_lit(map: &mut [u16], k: u32) -> usize {
    if k >= 65536 {
        return 0;
    }
    lit_blocks(map, |b| {
        // a zero stays zero: no condition per count
        for x in b.iter_mut() {
            *x = ((*x as u32 * k) >> 16) as u16;
        }
    })
}

/// `halve` over the blocks that hold a count. Returns the counts of the blocks it changed.
pub fn halve_lit(map: &mut [u16]) -> usize {
    lit_blocks(map, |b| {
        // (x >> 1) for x >= 2, 1 for x == 1, 0 for x == 0
        for x in b.iter_mut() {
            *x = (*x >> 1).max((*x).min(1));
        }
    })
}

/// `f` on every block of `map` that holds a count; the counts of those blocks.
fn lit_blocks(map: &mut [u16], mut f: impl FnMut(&mut [u16])) -> usize {
    let mut n = 0;
    for b in map.chunks_mut(BLOCK) {
        if b.iter().fold(0, |a, &x| a | x) != 0 {
            f(b);
            n += b.len();
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Maps of every kind the screen holds: empty, one count, sparse traces, a full and a saturated map, a count at
    /// each end of a block, and lengths that are no multiple of a block or of a vector.
    fn maps() -> Vec<Vec<u16>> {
        let mut out = vec![Vec::new(), vec![0; 1], vec![1; 1], vec![0; BLOCK - 1], vec![65535; BLOCK + 1]];
        for len in [BLOCK, 3 * BLOCK + 7, 970 * 448] {
            out.push(vec![0; len]);
            let mut ends = vec![0; len];
            for b in (0..len).step_by(BLOCK) {
                ends[b] = 1;
                ends[(b + BLOCK - 1).min(len - 1)] = 3;
            }
            out.push(ends);
            // a pseudo-random picture: most counts zero, the rest anywhere from 1 to the top
            let mut s = 0x9e37_79b9_u32 ^ len as u32;
            out.push(
                (0..len)
                    .map(|_| {
                        s ^= s << 13;
                        s ^= s >> 17;
                        s ^= s << 5;
                        if s.is_multiple_of(7) {
                            (s >> 16) as u16 | 1
                        } else {
                            0
                        }
                    })
                    .collect(),
            );
            out.push((0..len).map(|i| (i % 65536) as u16).collect());
        }
        // a trace two rows high across a picture 970 wide, as the screen's maps hold
        let mut trace = vec![0; 970 * 448];
        for x in 0..970 {
            let y = 100 + (x / 50 % 2) * 180;
            trace[y * 970 + x] = 24;
            trace[(y + 1) * 970 + x] = 24 * 255;
        }
        out.push(trace);
        // blocks whose only count has its low byte zero (0x100) or only the top bit (0x8000): a block taken as empty
        // from part of the bits of its counts leaves them as they were
        for high in [0x100, 0x8000, 0xff00] {
            let mut m = vec![0; 3 * BLOCK];
            m[BLOCK + 5] = high;
            out.push(m);
        }
        out
    }

    // Break it catches: a block taken as empty from part of its counts (its first or last count, a narrower OR, the
    // low byte of each count only), a
    // factor rounded or clamped otherwise than the reference's, a count that `halve` takes to 0 or leaves above 1.
    #[test]
    fn decay_over_the_lit_blocks_equals_the_reference_bit_for_bit() {
        for map in maps() {
            for k in [0, 1, 255, 32768, 40000, 65535, 65536, u32::MAX] {
                let (mut want, mut got) = (map.clone(), map.clone());
                decay(&mut want, k);
                decay_lit(&mut got, k);
                assert!(want == got, "decay by {k}, {} counts", map.len());
            }
        }
    }

    #[test]
    fn halving_over_the_lit_blocks_equals_the_reference_bit_for_bit() {
        for map in maps() {
            let (mut want, mut got) = (map.clone(), map.clone());
            for _ in 0..3 {
                halve(&mut want);
                halve_lit(&mut got);
                assert!(want == got, "halving, {} counts", map.len());
            }
        }
        let mut small = vec![0, 1, 2, 3, 4, 5, 65535];
        halve_lit(&mut small);
        assert_eq!(small, [0, 1, 1, 1, 2, 2, 32767]);
    }

    // Break it catches: a block without counts changed (the reference skips its empty counts with a check per count,
    // which keeps it scalar; here an empty block is skipped after one check of the whole block, and a lit one changed
    // without a check per count), a lit block left out, or one whose only count has a zero low byte taken as empty.
    #[test]
    fn only_the_blocks_that_hold_a_count_are_changed() {
        let mut map = vec![0u16; 10 * BLOCK + 5];
        assert_eq!(decay_lit(&mut map, 30000), 0, "an empty map: nothing changed");
        assert_eq!(halve_lit(&mut map), 0);
        map[3 * BLOCK + 1] = 7;
        map[10 * BLOCK + 4] = 9;
        assert_eq!(decay_lit(&mut map, 65535), BLOCK + 5, "a whole block and the short last one");
        assert_eq!(halve_lit(&mut map), BLOCK + 5);
        // decayed to zero: the block holds nothing any more and is left alone from then on
        decay_lit(&mut map, 0);
        assert_eq!(decay_lit(&mut map, 30000), 0);
        map[0] = 5;
        assert_eq!(decay_lit(&mut map, 65536), 0, "a factor of 1: nothing to change");
        assert_eq!(map[0], 5);
        for high in [0x100, 0x8000] {
            let mut m = vec![0u16; 2 * BLOCK];
            m[BLOCK + 9] = high;
            assert_eq!(decay_lit(&mut m, 32768), BLOCK, "a block holding only {high:#x}");
            assert_eq!(m[BLOCK + 9], high / 2);
            assert_eq!(halve_lit(&mut m), BLOCK);
            assert_eq!(m[BLOCK + 9], high / 4);
        }
    }
}
