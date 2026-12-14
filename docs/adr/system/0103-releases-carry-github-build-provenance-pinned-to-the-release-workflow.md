# ADR 0103: Releases carry GitHub build provenance, and only the release workflow of dekajoule/oos counts as signer

- Status: proposed
- Date: 2026-12-07 (decided by the maintainer)
- Category: system

Adds to ADR 0012 (the Ed25519 signature of an update package stays as it is).

## Context

An update package is signed with the community key, which is in the repository on purpose (ADR 0012). The signature
stops damaged and mistaken packages; it says nothing about who built a file, since anyone can sign with that key. A
release on GitHub was trusted because of where it was downloaded from, and `SHA256SUMS` beside the files only says
that a download is complete: whoever can replace a file can replace the sums too. Forks build releases with the same
names from the same tree.

GitHub's artifact attestations sign an in-toto statement about files with a short-lived Sigstore certificate that
names the workflow run (repository, workflow file, ref, runner). `gh attestation verify` checks the signature, the
transparency log and the file's digest, and can be held to one signing workflow.

## Decision

- **Every tag build attests its release.** The job `draft-release` of `.github/workflows/image.yml` signs one
  build-provenance attestation (`actions/attest-build-provenance`, pinned by commit) for every file of the draft and
  SHA256SUMS, and for the source archives the build read, each checked against its pin (`tools/release-sources.sh
  sums`, which fails on a missing or different one). The signing token exists only in that job (`id-token: write`,
  `attestations: write`), which runs only for the push of a tag, never in a call from another workflow; the bundle is
  attached to the release.
- **One signer identity is accepted:** the workflow `dekajoule/oos/.github/workflows/image.yml` at a tag
  `refs/tags/vX.Y.Z` of `dekajoule/oos`, started by that tag, on GitHub's own runners. `tools/release-verify.py` holds
  a download to exactly that and refuses every other identity; the docs give the matching `gh attestation verify`
  command, with the full identity at the tag (`--cert-identity`, `--source-ref`), never `--signer-workflow` alone,
  which accepts a run on any branch. A fork's release workflow, its signing identities and a run on a branch are not
  accepted.
- **No key of our own.** Nothing is kept secret for the provenance, and nothing can be lost.
- **The scope does not check it.** The attestation is checked on a computer before a file goes to a scope; the scope
  keeps checking the Ed25519 signature only.

## Alternatives

- **A release signing key of our own** (minisign, GPG, or an Ed25519 key beside the community key): a secret to keep
  offline and to rotate, and a scope or user would have to learn a new key. Rejected by the maintainer.
- **Accepting any attestation of the repository** (`gh attestation verify --repo` alone, as the fork documents it):
  every workflow of the repository could then vouch for a release file, a pull request check among them.
- **`--signer-workflow` with the release workflow**: also accepts a run of that file on a branch, which anyone who can
  push a branch can start with the permissions the pushed file asks for.
- **Attesting only the files CI builds:** the source archives that a release has to carry would have no provenance,
  although the build reads exactly those bytes.

## Consequences

- `image.yml` keeps its name and the release stays in its job `draft-release`; renaming it changes the identity, and
  the tool and the docs have to follow in the same pull request. A caller of `image.yml` (the weekly run) has to grant
  the two permissions, or its run does not start.
- The Ubuntu source packages a release carries are added by hand and are never read by the job: they carry no
  attestation. Releases before the first tag built with this record have none either.
- Verifying needs the GitHub CLI and the network (or a trusted root for offline use); `SHA256SUMS` stays for people
  without it.
- The identity is as strong as the control over who creates `v*` tags: a tag on any commit, an unreviewed one with a
  changed `image.yml` among them, yields an accepted attestation. The repository has no tag ruleset yet; one that
  lets only the maintainer create `v*` tags should come with this record.
- Not yet run: the first tag after this record is the first real attestation.

## References

[update.md](../../update.md#where-a-release-comes-from), `.github/workflows/image.yml`, `tools/release-verify.py`,
`tools/release-sources.sh`, ADR 0012.
