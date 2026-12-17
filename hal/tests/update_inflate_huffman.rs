// SPDX-License-Identifier: GPL-2.0-or-later
//! The update's inflate refuses a Huffman code whose lengths are over-subscribed or incomplete, and takes the cases
//! zlib allows: a literal/length or distance code of a single code of length 1, and a distance code whose lengths are
//! all zero (RFC 1951 3.2.7). The code length code must always be complete, and codes up to the longest length, 15,
//! decode. Pinned at the decoder entry with dynamic blocks built here, so the check holds whichever decoder stands
//! behind `inflate`.
use oos_hal::update::inflate::inflate;

/// Canonical Huffman codes (RFC 1951 3.2.2) of `lens`, as (code, length) per symbol.
fn canonical(lens: &[u32]) -> Vec<(u32, u32)> {
    let mut count = [0u32; 16];
    for &l in lens {
        count[l as usize] += 1;
    }
    count[0] = 0;
    let (mut next, mut code) = ([0u32; 16], 0);
    for bits in 1..16 {
        code = (code + count[bits - 1]) << 1;
        next[bits] = code;
    }
    lens.iter()
        .map(|&l| {
            let c = next[l as usize];
            next[l as usize] += (l > 0) as u32;
            (c, l)
        })
        .collect()
}

/// The code length code of the lengths 1, 2 and 2 for the symbols 0, 1 and 2, as (symbol, length): enough for codes
/// of the lengths 0, 1 and 2.
const SHORT: &[(usize, u32)] = &[(0, 1), (1, 2), (2, 2)];
/// The order in which the lengths of the code length code are sent.
const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// A last dynamic block. `lit` lists the literal/length symbols and `dist` the distance symbols with their lengths,
/// `data` the symbols of the block (literal/length symbols 0..=285, `Dist` for a distance symbol), in order. The
/// lengths are written with `SHORT` when they are all 2 or less, else with a code length code of length 4 for each of
/// the lengths 0..=15.
fn dynamic_block(lit: &[(usize, u32)], dist: &[(usize, u32)], data: &[Sym]) -> Vec<u8> {
    let every: Vec<(usize, u32)> = (0..16).map(|s| (s, 4)).collect();
    let short = lit.iter().chain(dist).all(|&(_, l)| l <= 2);
    dynamic_block_with(if short { SHORT } else { &every }, lit, dist, data)
}

/// As `dynamic_block`, with the code length code `pre` (symbol, length), which must give a code to every length used.
fn dynamic_block_with(pre: &[(usize, u32)], lit: &[(usize, u32)], dist: &[(usize, u32)], data: &[Sym]) -> Vec<u8> {
    let mut bits: Vec<u32> = Vec::new();
    let mut lit_lens = vec![0u32; 257.max(lit.iter().map(|&(s, _)| s + 1).max().unwrap_or(0))];
    for &(s, l) in lit {
        lit_lens[s] = l;
    }
    let mut dist_lens = vec![0u32; dist.iter().map(|&(s, _)| s + 1).max().unwrap_or(1)];
    for &(s, l) in dist {
        dist_lens[s] = l;
    }
    let mut pre_lens = [0u32; 19];
    for &(s, l) in pre {
        pre_lens[s] = l;
    }
    // as many code length lengths as reach the last one that is not zero, at least 4
    let n_pre = ORDER.iter().rposition(|&s| pre_lens[s] > 0).map_or(4, |i| (i + 1).max(4));
    // last block, dynamic codes, the counts, the code length lengths
    for (v, n) in
        [(1, 1), (2, 2), (lit_lens.len() as u32 - 257, 5), (dist_lens.len() as u32 - 1, 5), (n_pre as u32 - 4, 4)]
    {
        bits.extend((0..n).map(|i| (v >> i) & 1));
    }
    for &s in &ORDER[..n_pre] {
        bits.extend((0..3).map(|i| (pre_lens[s] >> i) & 1));
    }
    // a Huffman code goes out from its top bit
    let mut put_code = |(code, len): (u32, u32)| bits.extend((0..len).rev().map(|i| (code >> i) & 1));
    let cl = canonical(&pre_lens);
    for &l in lit_lens.iter().chain(&dist_lens) {
        put_code(cl[l as usize]);
    }
    let (lit_codes, dist_codes) = (canonical(&lit_lens), canonical(&dist_lens));
    for s in data {
        match *s {
            Sym::Lit(v) => put_code(lit_codes[v]),
            Sym::Dist(v) => put_code(dist_codes[v]),
        }
    }
    bits.chunks(8).map(|c| c.iter().rev().fold(0, |a, &x| a << 1 | x as u8)).collect()
}

enum Sym {
    Lit(usize),
    Dist(usize),
}
use Sym::{Dist, Lit};

/// The refusal of the data itself, not of a stream that ends early or grows too long.
const INVALID: &str = "deflate: invalid data";
const END: usize = 256;
/// Length 3 (no extra bits).
const LEN3: usize = 257;

#[test]
fn a_complete_literal_code_decodes() {
    let b = dynamic_block(&[(65, 1), (END, 1)], &[(0, 1)], &[Lit(65), Lit(END)]);
    assert_eq!(inflate(&b, 100).unwrap().0, b"A");
}

#[test]
fn an_over_subscribed_literal_code_is_refused() {
    let b = dynamic_block(&[(65, 1), (66, 1), (END, 1)], &[(0, 1)], &[Lit(65), Lit(END)]);
    assert_eq!(inflate(&b, 100).unwrap_err(), INVALID);
}

#[test]
fn an_incomplete_literal_code_is_refused() {
    let b = dynamic_block(&[(65, 2), (END, 2)], &[(0, 1)], &[Lit(65), Lit(END)]);
    assert_eq!(inflate(&b, 100).unwrap_err(), INVALID);
}

#[test]
fn a_single_distance_code_of_length_one_decodes() {
    let data = [Lit(65), Lit(LEN3), Dist(0), Lit(END)];
    let b = dynamic_block(&[(65, 1), (END, 2), (LEN3, 2)], &[(0, 1)], &data);
    assert_eq!(inflate(&b, 100).unwrap().0, b"AAAA");
}

#[test]
fn an_over_subscribed_distance_code_is_refused() {
    // three bytes before the match, so that any of the distance symbols 0..=2 reaches into the data and only the
    // over-subscribed code is wrong
    let data = [Lit(65), Lit(65), Lit(65), Lit(LEN3), Dist(0), Lit(END)];
    let b = dynamic_block(&[(65, 1), (END, 2), (LEN3, 2)], &[(0, 1), (1, 1), (2, 1)], &data);
    assert_eq!(inflate(&b, 100).unwrap_err(), INVALID);
}

#[test]
fn an_incomplete_distance_code_of_several_codes_is_refused() {
    let data = [Lit(65), Lit(LEN3), Dist(0), Lit(END)];
    let b = dynamic_block(&[(65, 1), (END, 2), (LEN3, 2)], &[(0, 2), (1, 2)], &data);
    assert_eq!(inflate(&b, 100).unwrap_err(), INVALID);
}

#[test]
fn a_distance_code_whose_lengths_are_all_zero_decodes() {
    let b = dynamic_block(&[(65, 1), (END, 1)], &[], &[Lit(65), Lit(END)]);
    assert_eq!(inflate(&b, 100).unwrap().0, b"A");
}

#[test]
fn a_literal_code_of_only_the_end_of_block_decodes() {
    let b = dynamic_block(&[(END, 1)], &[(0, 1)], &[Lit(END)]);
    assert_eq!(inflate(&b, 100).unwrap().0, b"");
}

/// The lengths 1, 2, ..., 14, 15 and 15 for 'A'..='O' and the end of block: every length a code may have, each used.
#[test]
fn a_literal_code_with_lengths_up_to_15_decodes() {
    let mut lit: Vec<(usize, u32)> = (1..=15).map(|l| (64 + l as usize, l)).collect();
    lit.push((END, 15));
    let data: Vec<Sym> = (65..=79).map(Lit).chain([Lit(END)]).collect();
    let b = dynamic_block(&lit, &[(0, 1)], &data);
    assert_eq!(inflate(&b, 100).unwrap().0, b"ABCDEFGHIJKLMNO");
}

/// The code length code with the lengths 2, 2 and 2 for the symbols 0, 1 and 2 leaves one code of length 2 unused.
#[test]
fn an_incomplete_code_length_code_is_refused() {
    let b = dynamic_block_with(&[(0, 2), (1, 2), (2, 2)], &[(65, 1), (END, 1)], &[(0, 1)], &[Lit(65), Lit(END)]);
    assert_eq!(inflate(&b, 100).unwrap_err(), INVALID);
}
