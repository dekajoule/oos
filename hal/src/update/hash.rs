// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! SHA-1 (only for the image id the stock loader checks, written here) and SHA-256 (FIPS 180-4, streaming, through the
//! crate `sha2`, ADR 0105). The tests check the FIPS / NIST example digests; SHA-512, which Ed25519 takes from the same
//! crate, is checked with them.

use sha2::Digest;

/// SHA-256 state, streaming.
#[derive(Clone, Default)]
pub struct Sha256(sha2::Sha256);

impl Sha256 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    pub fn finish(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}

/// SHA-256 of one buffer.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    sha2::Sha256::digest(data).into()
}

/// SHA-1 of the given parts in order (the stock loader's boot image id; not used for any security decision).
pub fn sha1(parts: &[&[u8]]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let total: u64 = parts.iter().map(|p| p.len() as u64).sum();
    let mut tail = [0u8; 64 + 72];
    let mut buf = [0u8; 64];
    let mut n = 0usize;
    let block = |h: &mut [u32; 5], b: &[u8]| {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b_, mut c, mut d, mut e] = *h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => ((b_ & c) | (!b_ & d), 0x5a827999),
                1 => (b_ ^ c ^ d, 0x6ed9eba1),
                2 => ((b_ & c) | (b_ & d) | (c & d), 0x8f1bbcdc),
                _ => (b_ ^ c ^ d, 0xca62c1d6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b_.rotate_left(30);
            b_ = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b_, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    };
    for p in parts {
        for &x in p.iter() {
            buf[n] = x;
            n += 1;
            if n == 64 {
                block(&mut h, &buf);
                n = 0;
            }
        }
    }
    tail[..n].copy_from_slice(&buf[..n]);
    tail[n] = 0x80;
    let len = if n < 56 { 64 } else { 128 };
    tail[len - 8..len].copy_from_slice(&(total * 8).to_be_bytes());
    for c in tail[..len].chunks(64) {
        block(&mut h, c);
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// Lower-case hex of a byte string.
pub fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(2 * b.len());
    for x in b {
        s.push_str(&format!("{:02x}", x));
    }
    s
}

/// Bytes from hex (even length, only the digits 0-9, a-f and A-F); None on anything else.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    // `from_str_radix` takes a sign too: "+f" would be 0x0f
    if !s.len().is_multiple_of(2) || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()).collect()
}

/// `N` bytes written as exactly `2N` lowercase hex digits, the spelling `hex` writes: no space before, after or
/// between them, no capital (`unhex` trims and takes both cases, which a release statement and a package's `sig` line
/// must not). Digits only, so nothing is trimmed and the length of what `unhex` returns is the length of the text.
pub fn lower_hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    unhex(s)?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    type Sha512 = sha2::Sha512;

    fn sha512(data: &[u8]) -> [u8; 64] {
        sha2::Sha512::digest(data).into()
    }

    /// The NIST example messages (FIPS 180-4 examples; the 448- and 896-bit ones and a million 'a').
    const M448: &[u8] = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    const M896: &[u8] = concat!(
        "abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmn",
        "hijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
    )
    .as_bytes();

    #[test]
    fn fips_examples() {
        let million = vec![b'a'; 1_000_000];
        let cases: [(&[u8], &str, &str); 5] = [
            (
                b"",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce\
                 47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
            ),
            (
                b"abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
                 2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            ),
            (
                M448,
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
                "204a8fc6dda82f0a0ced7beb8e08a41657c16ef468b228a8279be331a703c335\
                 96fd15c13b1b07f9aa1d3bea57789ca031ad85c7a71dd70354ec631238ca3445",
            ),
            (
                M896,
                "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1",
                "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018\
                 501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909",
            ),
            (
                &million,
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
                "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973eb\
                 de0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b",
            ),
        ];
        for (m, d256, d512) in cases {
            assert_eq!(hex(&sha256(m)), d256, "sha256 of {} bytes", m.len());
            assert_eq!(hex(&sha512(m)), d512, "sha512 of {} bytes", m.len());
        }
    }

    #[test]
    fn streaming_matches_one_shot() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7 + 3) as u8).collect();
        for cut in [0, 1, 55, 56, 63, 64, 65, 111, 112, 127, 128, 129, 500, 1000] {
            let mut a = Sha256::new();
            a.update(&data[..cut]);
            a.update(&data[cut..]);
            assert_eq!(a.finish(), sha256(&data), "sha256 cut {}", cut);
            let mut b = Sha512::new();
            for c in data[..cut].chunks(3) {
                b.update(c);
            }
            b.update(&data[cut..]);
            assert_eq!(<[u8; 64]>::from(b.finalize()), sha512(&data), "sha512 cut {}", cut);
        }
    }

    /// A megabyte and 77 bytes of xorshift64 output, fed in pieces of 1 to 997 bytes; the digests are Python's
    /// `hashlib` of the same bytes.
    #[test]
    fn large_pseudo_random_input() {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let data: Vec<u8> = (0..(1 << 20) + 77)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 32) as u8
            })
            .collect();
        let (mut a, mut b) = (Sha256::new(), Sha512::new());
        let (mut rest, mut piece) = (&data[..], 1);
        while !rest.is_empty() {
            let (p, r) = rest.split_at(piece.min(rest.len()));
            a.update(p);
            b.update(p);
            rest = r;
            piece = piece % 997 + 1;
        }
        assert_eq!(hex(&a.finish()), "960c399057973f18c12722efef778d948de553267837cb884ff2fb858c86c8e0");
        assert_eq!(
            hex(&b.finalize()),
            "1fa9c19cf34257c9c09ca3b215bc101b35c87a2f96a8948097bc94094df8cede\
             2a936cb416e34d0fc69e24496d11050d23894a46a121fabfacfa7ce2abc1b0c2"
        );
    }

    #[test]
    fn sha1_examples() {
        assert_eq!(hex(&sha1(&[b"abc"])), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hex(&sha1(&[b""])), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(&sha1(&[b"abcdbcdecdefdefgefghfghighij", b"hijkijkljklmklmnlmnomnopnopq"])),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(unhex("00ff10"), Some(vec![0, 255, 16]));
        assert_eq!(unhex("0"), None);
        assert_eq!(unhex("zz"), None);
        assert_eq!(hex(&[0xab, 1]), "ab01");
    }
}
