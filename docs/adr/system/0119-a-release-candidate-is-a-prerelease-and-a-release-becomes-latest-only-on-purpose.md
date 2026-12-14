# ADR 0119: A release candidate is a prerelease, and a release becomes latest only on purpose

- Status: proposed
- Date: 2026-12-11
- Category: system

Adds to ADR 0103 and ADR 0106 (what the release workflow drafts and signs) and to ADR 0065 (the changelog of a
release). The update's checks of ADR 0012 and ADR 0106 stay as they are.

## Context

A release was one tag, `vX.Y.Z`: the workflow `image.yml` builds it, signs the release statement, attests the files
and drafts the release; the maintainer adds the source files and publishes it, until now with
`gh release edit vX.Y.Z --draft=false --latest`. The maintainer wants release candidates, to let people try a release
before it is one, and a defined way to make a given release the latest one.

What "latest" decides: GitHub's latest release is what `/releases/latest` opens, which the install and update pages of
the wiki link to, and what `gh release download` without a tag reads: the image build in CI takes the kernel base from
it (`image.yml`, also in the weekly run). GitHub never takes a draft or a prerelease as latest. Among the others it
takes the one the release says (`make_latest`), or, when none says, the newest by date and version.

What a tag `v0.3.0-rc.1` did before this record: it was built, signed and attested (the environment `release` takes
`v*`, the release statement and `tools/release-verify.py` take a tag with a suffix), but the draft failed on the
changes in `changelog.d/` (`tools/changelog.py --release` takes `X.Y.Z` only) or had empty notes, and it was drafted as
an ordinary release, which publishing would have made latest.

On the scope nothing compares versions: an update is refused as older by its build id (the UTC time of the build),
not by its release tag, which is only shown (`current.release`).

## Decision

**A release candidate is the tag `vX.Y.Z-rc.N` (N from 1), built, signed and attested as a release and drafted as a
prerelease that is never latest; a release, candidate or final, becomes latest only by the maintainer's explicit step
`tools/release.py latest`, and every step says whether it is latest instead of leaving it to GitHub.**

- Tags: `vX.Y.Z` (final) and `vX.Y.Z-rc.N` (release candidate, a SemVer pre-release, sorted before `vX.Y.Z`, N from
  1). `tools/release.py kind` names them. The first step of the release job, `tools/release.py tree`, refuses any
  other tag, and a tree that cannot be that release, before anything is signed or attested.
- The crates (`hal`, `dsp`, `ui`, `fpgad`) are at `X.Y.Z` for a final release. For a candidate they are at
  `X.Y.Z-rc.N` or at `X.Y.Z`. So the release's version pull request may come before its first candidate, and the final
  release may be tagged on the same tree as its last candidate. What says which candidate a package is, is the tag
  and the `release` line of its statement, not the crates' version. Another `X.Y.Z` is refused.
- `CHANGELOG.md` has no sections of candidates; `tools/changelog.py --release` refuses `X.Y.Z-rc.N`. A candidate's
  notes are the section `## X.Y.Z`, when the version pull request has written it, with the changes still in
  `changelog.d/` added; without that section, the changes in `changelog.d/`. A candidate with no change in either is
  refused (a tag on the wrong commit). A final release, as before, has an empty `changelog.d/`, and its notes are its
  section. When that section was written before a candidate, `tools/changelog.py --release X.Y.Z` adds the later
  changes to it (an item that is there already is left out) instead of writing a second one; it refuses when that is
  not clear (`## Unreleased` as well, or the section not the newest).
- The job `draft-release` drafts a candidate with `--prerelease --latest=false`; it never publishes anything.
- `tools/release.py` is the maintainer's way after the draft, a dry run unless `--execute`. `publish` makes the draft a
  release: a candidate stays a prerelease and is never latest; a final release is latest only with `--latest`.
  `latest` makes a published release the latest one: a final release (also an older one, to step back from a bad
  release), or a candidate. A candidate made latest stops being a prerelease for good; it stays a normal release after
  the final one. For that step it warns that `/releases/latest`, the wiki and the kernel source of CI then point to
  the candidate. Before either step it checks three things: `SHA256SUMS` lists every file with the SHA-256 GitHub
  reports, `tools/release-sources.sh check` passes (the sources the GPL asks for go with a candidate too), and the
  notes no longer carry the draft's line "Still to add before this draft is published". `public` downloads
  `SHA256SUMS` and the `.GEL` without a login and compares them, before anything announces the release.
- The update keeps comparing builds: a candidate goes under its final release, which is built later, without a
  question; a candidate installed after the final release is a downgrade (`--downgrade`), as every older build.

## Alternatives

- **A workflow `release-publish.yml` started by hand with the tag, prerelease and latest as inputs:** it would need a
  token that can write releases and a guard that only the maintainer starts it, for a step that is the maintainer's
  anyway. A script run with the maintainer's login, or as the App through `tools/as-agent.sh`, needs neither, and its
  dry run shows the change first. Not taken now; a workflow can call the same script later.
- **Candidates as drafts only, never published:** a draft is seen only by who can write the repository; the people who
  try a candidate need its files.
- **A section `## X.Y.Z-rc.N` in `CHANGELOG.md` for every candidate:** the final release would repeat or scatter the
  same changes, and `changelog.d/` would be empty before the release it belongs to.
- **Compare release tags on the scope (SemVer, pre-release before final):** a build without a release statement has no
  tag, and the build id already orders every package the same way, whoever built it.

## Consequences

- `/releases/latest`, the wiki, the install pages and the kernel source of CI stay on the last final release while a
  candidate is out, unless the maintainer makes the candidate latest on purpose.
- A candidate needs the same work as a release: the version in the crates, the source files, the maintainer's
  approval of the environment `release`.
- The final release after candidates is a new tag and a new build, so its build is newer than every candidate's, also
  when it is tagged on the same tree as its last candidate.
- A candidate made latest stays latest until another release is; making a later final release latest is a step of its
  own (`publish --latest`).
- Worth a second look when a candidate brings a new kernel base: CI's image build reads the base from the latest
  release, which a candidate is not, so the new archive is found only once a release that carries it is latest (a
  final release with a new base has the same wait between its tag and its publication).

## References

- `.github/workflows/image.yml` (job `draft-release`), `tools/release.py`, `tools/changelog.py`,
  `tools/tests/test_release_steps.py`
- [docs/update.md](../../update.md) (release, release statement)
- ADR 0065, ADR 0103, ADR 0106
