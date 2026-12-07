# ADR 0103: The update checks signatures, hashes and inflates with vetted crates

- Status: proposed
- Date: 2026-12-07
- Category: process

## Context

ADR 0013 keeps `libc` as the only dependency and names Ed25519 and SHA-2 among what is written in the tree. The
update is the one place where OOS decides on its own whether foreign bytes may replace the system on the card:
`hal/src/update/ed25519.rs` (a field, curve and scalar arithmetic of 410 lines), the SHA-256 and SHA-512 of
`hal/src/update/hash.rs` and the deflate decoder of `hal/src/update/inflate.rs` (the ramdisk of an image). Our
own code passed the RFC 8032 and FIPS vectors, but it was written for clarity, read by few, and only as strict as
its author thought of: it took public keys and an R of small order, and Huffman codes with more codes than their
lengths allow. The same functions exist as maintained, widely used and audited crates, written for exactly these
checks. Release 0.2.2 of the fork yottabytesolutions/oos made the same step.

## Decision

The update's Ed25519 (`ed25519-dalek`, `verify_strict`), SHA-256 and SHA-512 (`sha2`) and raw deflate
(`miniz_oxide`) come from crates.io, with their default features off. Every crate the four crates may depend on is
listed with its licence in `tools/crates.txt`, which `tools/check.sh target` holds `cargo tree` to; a new line there
is the maintainer's decision. Everything else of ADR 0013 stands, and so does its rule for any other code: written in
the tree unless there is a strong reason.

## Alternatives

- **Keep our own code and add the missing checks.** Each check found missing is one more line to get right, with no
  second reader; the crates already carry them, with their own tests and audits.
- **`flate2` instead of `miniz_oxide`.** `flate2` is a wrapper around `miniz_oxide` (its Rust backend) with a
  streaming API the update does not need; one crate fewer.
- **`ring` or `aws-lc-rs`.** C and assembly built by a C compiler for the scope, a larger build, and licences that
  are not simply GPL-2.0 compatible.

## Consequences

- About 650 lines of cryptography and decoder leave the tree. The programs for the scope link 15 more crates
  (all MIT, BSD-3-Clause or 0BSD for OOS, listed in THIRD-PARTY-LICENSES.md with their texts in
  `rootfs/initramfs/etc/licenses/rust-crates.txt`); `oos-update` grows by 62 KB (990 568 to 1 053 648 bytes, release
  build for the scope, 2026-12-07).
- The update refuses more than before: a key or an R of small order, and malformed Huffman codes. No package signed
  by `oos-update sign` is affected; the tests of `ed25519.rs` and `inflate.rs` name each case.
- A crate update is a pull request that changes the lock files; the tests of the update (RFC 8032 vectors, hostile
  input) run against the new version.
- The crates are taken at their versions in the lock files; when one of them publishes a security advisory, the lock
  files are moved on.
- When accepted, ADR 0013 reads "accepted, amended by ADR 0103".

## References

`hal/src/update/ed25519.rs`, `hal/src/update/hash.rs`, `hal/src/update/inflate.rs`, `tools/crates.txt`,
`tools/check.sh` (layer `target`), [docs/update.md](../../update.md), [fork/deps.md](../../fork/deps.md),
ADR 0013, ADR 0033.
