// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ed25519 signatures (RFC 8032) through the crate `ed25519-dalek` (ADR 0105). OOS only verifies update packages on
//! the unit (a public operation); signing runs on the developer's machine.
//!
//! `verify` takes a signature only when all of these hold: the key is the canonical encoding of a curve point
//! (RFC 8032 5.1.3: y below p, no sign bit on x = 0), the key and R are not of small order, S is below the group
//! order L, R is a canonical encoding, and [S]B = R + [k]A without the cofactor. The tests below hold each.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

/// Public key of a 32-byte secret seed.
pub fn public_key(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

/// Signature of `msg` with the secret seed.
pub fn sign(seed: &[u8; 32], msg: &[u8]) -> [u8; 64] {
    SigningKey::from_bytes(seed).sign(msg).to_bytes()
}

/// The key of 32 bytes, when they are the canonical encoding of a curve point. `VerifyingKey::from_bytes` also takes
/// a y of p or more (reduced), and x = 0 with the sign bit set; the encoding of the decoded point is compared.
fn key(pk: &[u8; 32]) -> Option<VerifyingKey> {
    VerifyingKey::from_bytes(pk).ok().filter(|k| k.to_edwards().compress().to_bytes() == *pk)
}

/// True when `sig` is a valid signature of `msg` under the public key `pk` (`verify_strict`, see the module).
pub fn verify(pk: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
    key(pk).is_some_and(|k| k.verify_strict(msg, &Signature::from_bytes(sig)).is_ok())
}

#[cfg(test)]
mod tests {
    use super::super::hash::{hex, unhex};
    use super::*;
    use curve25519_dalek::{constants::ED25519_BASEPOINT_POINT, traits::Identity, EdwardsPoint, Scalar};

    /// Group order L = 2^252 + 27742317777372353535851937790883648493, little-endian 64-bit words.
    const L: [u64; 4] = [0x5812631a5cf5d3ed, 0x14def9dea2f79cd6, 0, 0x1000000000000000];

    fn arr<const N: usize>(s: &str) -> [u8; N] {
        unhex(s).unwrap().try_into().unwrap()
    }

    /// The signature with S replaced by the 256-bit number `s` (little-endian words).
    fn with_s(sig: &[u8; 64], s: [u64; 4]) -> [u8; 64] {
        let mut out = *sig;
        for (c, w) in out[32..].chunks_mut(8).zip(s) {
            c.copy_from_slice(&w.to_le_bytes());
        }
        out
    }

    // RFC 8032 7.1, TEST 1..3 and TEST SHA(abc); TEST 1024 is `RFC8032_1024`
    const VECTORS: [(&str, &str, &str, &str); 4] = [
        (
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            "",
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        ),
        (
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            "72",
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        ),
        (
            "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            "af82",
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
        ),
        (
            "833fe62409237b9d62ec77587520911e9a759cec1d19755b7da901b96dca3d42",
            "ec172b93ad5e563bf4932c70e1245034c35467ef2efd4d64ebf819683467e2bf",
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            "dc2a4459e7369633a52b1bf277839a00201009a3efbf3ecb69bea2186c26b58909351fc9ac90b3ecfdfbc7c66431e0303dca179c138ac17ad9bef1177331a704",
        ),
    ];

    /// RFC 8032 7.1, TEST 1024: secret key, public key, the message of 1023 bytes, signature.
    const RFC8032_1024: [&str; 4] = [
        "f5e5767cf153319517630f226876b86c8160cc583bc013744c6bf255f5cc0ee5",
        "278117fc144c72340f67d0f2316e8386ceffbf2b2428c9c51fef7c597f1d426e",
        concat!(
            "08b8b2b733424243760fe426a4b54908632110a66c2f6591eabd3345e3e4eb98fa6e264bf09efe12ee50f8f54e9f77b1e355f6c5",
            "0544e23fb1433ddf73be84d879de7c0046dc4996d9e773f4bc9efe5738829adb26c81b37c93a1b270b20329d658675fc6ea534e0",
            "810a4432826bf58c941efb65d57a338bbd2e26640f89ffbc1a858efcb8550ee3a5e1998bd177e93a7363c344fe6b199ee5d02e82",
            "d522c4feba15452f80288a821a579116ec6dad2b3b310da903401aa62100ab5d1a36553e06203b33890cc9b832f79ef80560ccb9",
            "a39ce767967ed628c6ad573cb116dbefefd75499da96bd68a8a97b928a8bbc103b6621fcde2beca1231d206be6cd9ec7aff6f6c9",
            "4fcd7204ed3455c68c83f4a41da4af2b74ef5c53f1d8ac70bdcb7ed185ce81bd84359d44254d95629e9855a94a7c1958d1f8ada5",
            "d0532ed8a5aa3fb2d17ba70eb6248e594e1a2297acbbb39d502f1a8c6eb6f1ce22b3de1a1f40cc24554119a831a9aad6079cad88",
            "425de6bde1a9187ebb6092cf67bf2b13fd65f27088d78b7e883c8759d2c4f5c65adb7553878ad575f9fad878e80a0c9ba63bcbcc",
            "2732e69485bbc9c90bfbd62481d9089beccf80cfe2df16a2cf65bd92dd597b0707e0917af48bbb75fed413d238f5555a7a569d80",
            "c3414a8d0859dc65a46128bab27af87a71314f318c782b23ebfe808b82b0ce26401d2e22f04d83d1255dc51addd3b75a2b1ae078",
            "4504df543af8969be3ea7082ff7fc9888c144da2af58429ec96031dbcad3dad9af0dcbaaaf268cb8fcffead94f3c7ca495e056a9",
            "b47acdb751fb73e666c6c655ade8297297d07ad1ba5e43f1bca32301651339e22904cc8c42f58c30c04aafdb038dda0847dd988d",
            "cda6f3bfd15c4b4c4525004aa06eeff8ca61783aacec57fb3d1f92b0fe2fd1a85f6724517b65e614ad6808d6f6ee34dff7310fdc",
            "82aebfd904b01e1dc54b2927094b2db68d6f903b68401adebf5a7e08d78ff4ef5d63653a65040cf9bfd4aca7984a74d371459867",
            "80fc0b16ac451649de6188a7dbdf191f64b5fc5e2ab47b57f7f7276cd419c17a3ca8e1b939ae49e488acba6b965610b5480109c8",
            "b17b80e1b7b750dfc7598d5d5011fd2dcc5600a32ef5b52a1ecc820e308aa342721aac0943bf6686b64b2579376504ccc493d97e",
            "6aed3fb0f9cd71a43dd497f01f17c0e2cb3797aa2a2f256656168e6c496afc5fb93246f6b1116398a346f1a641f3b041e989f791",
            "4f90cc2c7fff357876e506b50d334ba77c225bc307ba537152f3f1610e4eafe595f6d9d90d11faa933a15ef1369546868a7f3a45",
            "a96768d40fd9d03412c091c6315cf4fde7cb68606937380db2eaaa707b4c4185c32eddcdd306705e4dc1ffc872eeee475a64dfac",
            "86aba41c0618983f8741c5ef68d3a101e8a3b8cac60c905c15fc910840b94c00a0b9d0",
        ),
        "0aab4c900501b3e24d7cdf4663326a3a87df5e4843b2cbdb67cbf6e460fec350\
         aa5371b1508f9f4528ecea23c436d94b5e8fcd4f681e30a6ac00a9704a188a03",
    ];

    #[test]
    fn rfc8032_vectors() {
        let [sk, pk, msg, sig] = RFC8032_1024;
        for (sk, pk, msg, sig) in VECTORS.into_iter().chain([(sk, pk, msg, sig)]) {
            let sk: [u8; 32] = arr(sk);
            let pk: [u8; 32] = arr(pk);
            let msg = unhex(msg).unwrap();
            let sig: [u8; 64] = arr(sig);
            assert_eq!(hex(&public_key(&sk)), hex(&pk));
            assert_eq!(hex(&sign(&sk, &msg)), hex(&sig));
            assert!(verify(&pk, &msg, &sig));
        }
        assert_eq!(unhex(RFC8032_1024[2]).unwrap().len(), 1023);
    }

    #[test]
    fn tampering_is_refused() {
        let (sk, pk, _, _) = VECTORS[2];
        let sk: [u8; 32] = arr(sk);
        let pk: [u8; 32] = arr(pk);
        let msg = b"OOS update package".to_vec();
        let sig = sign(&sk, &msg);
        assert!(verify(&pk, &msg, &sig));
        let mut m2 = msg.clone();
        m2[3] ^= 1;
        assert!(!verify(&pk, &m2, &sig));
        for i in [0, 31, 32, 63] {
            let mut s2 = sig;
            s2[i] ^= 0x10;
            assert!(!verify(&pk, &msg, &s2), "signature byte {} flipped", i);
        }
        // another key
        let other = public_key(&[7; 32]);
        assert!(!verify(&other, &msg, &sig));
        // a key that is not a curve point
        let mut bad = pk;
        bad[0] ^= 1;
        let _ = verify(&bad, &msg, &sig); // must not panic
    }

    #[test]
    fn order_of_the_base_point_is_l() {
        let mut p = EdwardsPoint::identity();
        let mut base = ED25519_BASEPOINT_POINT;
        for word in L {
            for bit in 0..64 {
                if word & (1 << bit) != 0 {
                    p += base;
                }
                base += base;
            }
        }
        assert_eq!(p, EdwardsPoint::identity());
    }

    /// S at or above L is refused (as before): S + L (the malleable twin of a valid signature), L itself, 2^256 - 1.
    #[test]
    fn non_canonical_s_is_refused() {
        let (_, pk, msg, sig) = VECTORS[1];
        let (pk, msg, sig): ([u8; 32], _, [u8; 64]) = (arr(pk), unhex(msg).unwrap(), arr(sig));
        assert!(verify(&pk, &msg, &sig));
        let mut s = [0u64; 4];
        let mut c = 0u128;
        for (i, (x, l)) in sig[32..].chunks(8).zip(L).enumerate() {
            let v = u64::from_le_bytes(x.try_into().unwrap()) as u128 + l as u128 + c;
            (s[i], c) = (v as u64, v >> 64);
        }
        for s in [s, L, [u64::MAX; 4]] {
            assert!(!verify(&pk, &msg, &with_s(&sig, s)), "S = {:x?}", s);
        }
    }

    /// Signatures of the wrong form: all zero, all ones, R not a curve point, R not canonical (y = p + 1 for y = 1).
    #[test]
    fn malformed_signatures_are_refused() {
        let (_, pk, msg, sig) = VECTORS[0];
        let (pk, msg, sig): ([u8; 32], _, [u8; 64]) = (arr(pk), unhex(msg).unwrap(), arr(sig));
        let mut not_canonical = [0xffu8; 32];
        (not_canonical[0], not_canonical[31]) = (0xee, 0x7f);
        for r in [[0; 32], [0xff; 32], not_canonical] {
            let mut bad = sig;
            bad[..32].copy_from_slice(&r);
            assert!(!verify(&pk, &msg, &bad), "R = {}", hex(&r));
        }
        assert!(!verify(&pk, &msg, &[0; 64]));
        assert!(!verify(&pk, &msg, &[0xff; 64]));
    }

    /// Keys that are not the canonical encoding of a point are refused, as before: y = p + v (v < 19, the only y
    /// with a second encoding) with either sign, and x = 0 with the sign bit (y = 1 and y = p - 1). The crate alone
    /// takes some of them.
    #[test]
    fn non_canonical_keys_are_refused() {
        let mut taken_by_the_crate = 0;
        for v in 0..19u8 {
            for sign in [0, 0x80] {
                let mut pk = [0xffu8; 32];
                (pk[0], pk[31]) = (0xed + v, 0x7f | sign);
                taken_by_the_crate += VerifyingKey::from_bytes(&pk).is_ok() as u32;
                assert!(key(&pk).is_none(), "y = p + {v}, sign {sign:#x}");
            }
        }
        assert!(taken_by_the_crate > 0, "the comparison in `key` has something to refuse");
        let mut one = [0u8; 32];
        (one[0], one[31]) = (1, 0x80);
        let mut minus_one = [0xffu8; 32];
        (minus_one[0], minus_one[31]) = (0xec, 0xff);
        for pk in [one, minus_one] {
            assert!(VerifyingKey::from_bytes(&pk).is_ok() && key(&pk).is_none(), "x = 0 with sign: {}", hex(&pk));
        }
    }

    /// New with the crate: a key or an R of small order is refused. The code before took both (checked against it):
    /// with the identity as key, R = identity and S = 0 verify for any message; and a signature of a real key with
    /// R = identity and S = k a, made with the secret scalar a.
    #[test]
    fn small_order_keys_and_r_are_refused() {
        let msg = b"OOS update package";
        let identity = EdwardsPoint::identity().compress().to_bytes();
        let mut forged = [0; 64];
        forged[..32].copy_from_slice(&identity);
        assert!(!verify(&identity, msg, &forged));
        assert!(!verify(&identity, b"another message", &forged));
        // every point of order 1, 2, 4 and 8 (the torsion of the curve) as key
        let mut t = curve25519_dalek::constants::EIGHT_TORSION;
        t.sort_by_key(|p| p.compress().to_bytes());
        for p in t {
            let k = p.compress().to_bytes();
            assert!(key(&k).is_some() && !verify(&k, msg, &forged), "small order key {}", hex(&k));
        }
        // R = identity under a real key: [S]B = R + [k]A holds for S = k a
        let (sk, pk, _, _) = VECTORS[0];
        let (sk, pk): ([u8; 32], [u8; 32]) = (arr(sk), arr(pk));
        let a = SigningKey::from_bytes(&sk).to_scalar();
        let mut h = sha2::Sha512::default();
        for part in [&identity[..], &pk, msg] {
            sha2::Digest::update(&mut h, part);
        }
        let k = Scalar::from_bytes_mod_order_wide(&sha2::Digest::finalize(h).into());
        let mut sig = forged;
        sig[32..].copy_from_slice((k * a).as_bytes());
        assert_eq!(ED25519_BASEPOINT_POINT * (k * a), key(&pk).unwrap().to_edwards() * k, "[S]B = R + [k]A");
        assert!(!verify(&pk, msg, &sig));
    }
}
