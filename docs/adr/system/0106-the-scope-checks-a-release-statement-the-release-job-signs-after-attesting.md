# ADR 0106: The scope checks a release statement that the release job signs after attesting the image

- Status: proposed
- Date: 2026-12-07
- Category: system

Amends ADR 0103 (its point "The scope does not check it") and, for the release statement only, its point "No key of
our own". The package signature of ADR 0012 stays as it is.

## Context

Since ADR 0103 every file of a release carries a build-provenance attestation of the workflow `image.yml` of
dekajoule/oos at the release tag, and `tools/release-verify.py` checks it on a computer. The scope checks only the
Ed25519 signature of the package, and the community key is public: anyone can make a package that every scope takes.
A scope cannot tell a release from a package somebody else built, and an update reaches it without a computer in
between: as `POST /update` from anyone on the bench network (`net.allow`), or from a USB stick with
`oos-update install /mnt/usb/FILE`. The maintainer decided that the scope itself checks where a release comes from.

What such a check has to live with:

- The scope has no network: everything it checks against is built into the image.
- An update is one file. The web page takes one body, the shell one path.
- Older scopes keep installing new releases: a release must still be a package they take.
- A check that fails for a reason outside the package (a key or root the scope does not know yet) must not lock the
  scope out of the update that would bring the new one.
- The update runs as root on hostile input from an unauthenticated network: every parser there is attack surface
  (ADR 0105).

## Decision

The maintainer accepted this option (b) on 2026-12-07: a release key of our own (id `23cf1546103e31fe`, its public
line in `keys/release.pub`), its secret `OOS_RELEASE_KEY` in the GitHub environment `release` (deployment policy: tags
`v*` only; required reviewer: the maintainer), and packages without a checked statement warned about and installed,
with `update.releases_only` off by default.

**The release job signs a release statement with a release key, after attesting the image, and puts it into the
package header; the scope checks that statement with the Ed25519 it already has.**

- The job `draft-release` of `image.yml` attests the image `oos-<v>.img` first. It then signs, with the release key,
  the header of the package from `target` on (build, kernel, size, the image's SHA-256, `trial kexec` and the other
  further lines), the tag and the SHA-256 of the Sigstore bundle of that attestation, and adds them as the last three
  further lines of the header (`release`, `attestation`, `rsig`, [update.md](../../update.md#release-statement)).
  The header is then signed with the community key as before, and the final files are attested as ADR 0103 says.
- The release key is an Ed25519 key of its own, not one of `keys/update.pub`. Its public part is in
  `keys/release.pub` and built into every image (`oos_hal::update::release_keys`). Its secret part is a secret of a
  GitHub environment `release` that only tags `v*` may use and that the maintainer approves for each run.

The scope (`oos_hal::update::release`, `oos-update install` and `verify`, the web page) reads the statement after the
package signature, and an update offered over the web page or from a USB stick shows:

| The package | What the web page answers and the shell prints | Install |
|---|---|---|
| a release: the statement checks against a key of `keys/release.pub` | `provenance: release v0.3.0 of dekajoule/oos (release key ..., attestation ...)` | goes on |
| no statement (a build of anyone, every release before this record) | `provenance: not a release of dekajoule/oos (no release signature); install it only if you know who built it` | goes on; refused when `update.releases_only = on` |
| a statement by a release key this build does not know (a newer key) | `provenance: NOT CHECKED: a release statement by release key ..., which this build does not know (its release is not shown)` | as no statement |
| a statement that does not hold: changed, malformed, or not signed by the known key it names | `REFUSED: RELEASE SIGNATURE INVALID ...` or `RELEASE STATEMENT INVALID (...)` | always refused |

- A tag that no known release key vouches for is never repeated: the scope shows the key id, not the claimed release.
- The shell and the job log also print `package sha256 <64 hex digits>`, the line of `SHA256SUMS` to compare with.
  `oos-update verify` says what a package is and refuses a false statement, but does not apply the switch below:
  whether this scope would install it is what `oos-update install` (a dry run without `--execute`) says.
  The web page keeps its first line (`signature ok, ...`) and adds the provenance as the second; a refusal is its
  409 `REFUSED: <reason>`. From a USB stick the dry run (`oos-update install FILE` without `--execute`) shows both
  lines before anything is written.
- `update.releases_only = on` in `/oos/system.conf` (or the image's `/etc/oos/system.conf`) makes the web page and
  the shell take only checked releases. It is off by default and written by hand in a root shell: no menu, SCPI or web
  setting switches it, since those are reachable without authentication. `oos-update install --any-build` (the
  authenticated SSH shell) installs anything signed in spite of it.

## Alternatives

- **(a) Verify the Sigstore bundle on the scope.** The scope would do what `gh attestation verify` does: read the
  bundle (JSON, base64), rebuild the DSSE pre-authentication encoding and check its ECDSA P-256 signature with the
  Fulcio leaf certificate, check the chain to an embedded Sigstore root (P-384) and the certificate's validity at the
  time the transparency log recorded, its SCT, the SAN against the pinned identity and the Fulcio extensions (issuer,
  source ref, GitHub's runners), the Rekor entry (the SET over canonical JSON, or the inclusion proof and the signed
  checkpoint), and that the in-toto subject is the package's SHA-256. It is the strongest check, with no key of ours.
  Against it:
  - **Size.** `sigstore` 0.15.1, the Rust client, with only its feature `verify` brings 225 crates for aarch64,
    `reqwest`, `hyper` and `tokio` among them, because `verify` pulls its Fulcio and Rekor clients; `bundle` the
    same (`cargo tree`, 2026-12-07). Assembled from RustCrypto instead (`p256`, `p384`, `x509-cert`, `serde_json`,
    `base64ct`), 27 crates beyond `tools/crates.txt` and a second generation of `digest`/`sha2` beside the one
    `ed25519-dalek` uses, and an estimated 1000 to 1500 lines of our own (not written) that parse JSON, DER and X.509
    from an unauthenticated upload as root.
  - **Upkeep of the root.** Sigstore distributes its trust root (`trusted_root.json`: Fulcio certificates, Rekor and
    CT log keys, timestamp authorities) by TUF, which needs the network. A scope would carry the root of its build.
    The roots move: Fulcio intermediates rotate, and Rekor v2 brings new log shards with their own keys, and RFC 3161
    timestamps where the SET was. A scope whose root is older than a release's signing material cannot check it, and
    the update that brings the new root is that release: a hard check locks the scope out, a soft one is the
    unchecked path again.
  - **Carrying the bundle.** The scope gets one file. The bundle could ride inside the package only if the image
    were attested instead of the package and the bundle appended outside the signed header, which the package format
    of the scopes in the field refuses (the image has to end where the header says); otherwise it is a second file
    to upload and to keep with the package on a stick.
- **(b) The release statement (taken).** One Ed25519 check more with the crates of ADR 0105, no new crate, about 250
  lines with the packer; older scopes keep the further lines and ignore them. What it costs: a key of our own, which
  ADR 0103 avoided. Its secret lives only in the release environment; losing it costs nothing that a new key in the
  next release does not mend (the release after shows "NOT CHECKED" on older scopes once). A stolen key labels
  packages as releases until a build drops it, but each statement names the attestation of its image: a forged one
  names an attestation that does not exist or that is for another image, which `tools/release-verify.py` finds from
  the package alone. The maintainer's existing key (`keys/update.pub`) at publication was looked at too: the
  statement would then change the attested package after its attestation, or travel as a second file.
- **(c) The host checks, the scope shows the digest.** About ten lines: the scope prints the package's SHA-256, and a
  person compares it with `SHA256SUMS` of a release they verified. It helps only when somebody compares 64 hex digits,
  and nothing against a package posted by a script on the bench network. Its digest line is part of (b).

## Consequences

- `keys/release.pub` holds the release key (id `23cf1546103e31fe`, 2026-12-07); its secret is only in the
  environment `release` (secret `OOS_RELEASE_KEY`). Packages built before the release job signs read as "not a
  release", which is true.
- The release job has two attestation steps, the image's first, and packs the package again with
  `oos-update pack --release --attestation --release-key` on an arm64 runner in the environment `release`; the image's
  bundle is attached as `oos-<v>.img.sigstore.json`. `tools/release-verify.py` checks that the package's `attestation`
  line names that bundle and that it attests the package's image for the statement's tag
  ([update.md](../../update.md#release-statement)). The install file `.GEL` keeps the package without a statement.
- The first release built with a key in `keys/release.pub` is a release to the scopes that run it; the scopes before
  it see "not a release" (or "NOT CHECKED") for it.
- A new release key comes in a release signed by the old one; the old key leaves `keys/release.pub` one release later.
- **Downgrade.** The statement does not change the downgrade check: an older build, release or not, still needs
  `--downgrade`, which only the shell gives. A genuine older release passes the statement check, so
  `update.releases_only` does not keep out a release with a known flaw; the build-time check does, while the state
  knows the installed build (update.md, "Not covered").
- **First install from the stock system.** `oos-update gel-install` from the USB stick refuses a false statement
  too and writes the provenance into the stick's log, but has no switch for releases only, and the `.GEL` keeps the
  package the image job made, without a statement. The `.GEL` is checked on a computer (`gh attestation verify` or
  `tools/release-verify.py`, ADR 0103) before it goes on the stick; from the first OOS start on, every update is
  checked on the scope.
- With `update.releases_only = on`, a development build (`boot/build-dev-image.sh`, the device test) installs only with
  `--any-build` from the shell, not from the web page.
- The update state keeps the checked release with the image; System > Update and `oos-update status` show it. The
  dialog after an install shows the job's last lines, which may leave out the provenance line.
- Host-tested only (unit tests of the statement and the state, a test of `oos-update pack` and `verify`, tests of
  `tools/release-verify.py` and of the job's order); the release job runs first at the next tag; nothing of it ran on a
  unit yet.
- Worth a second look when the Sigstore root can be brought to the scope with an update that the scope checks
  anyway, or when a small, maintained verifier crate for bundles exists: then (a) replaces the key.

## References

`hal/src/update/release.rs`, `hal/src/update/pkg.rs`, `fpgad/src/bin/oos-update.rs`, `ui/src/ui/update.rs`,
`keys/release.pub`, [update.md](../../update.md#release-statement), `.github/workflows/image.yml`,
`tools/release-verify.py`, ADR 0012, ADR 0103, ADR 0105.
