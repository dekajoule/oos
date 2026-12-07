#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""release-verify.py: a file of an OOS release was built by the release workflow of dekajoule/oos (ADR 0103).

    tools/release-verify.py FILE...                     every FILE has a build-provenance attestation of that workflow
    tools/release-verify.py --tag v0.2.4 FILE...        ... from the run of that tag
    tools/release-verify.py --bundle B.sigstore.json FILE...
                                                        ... read from the bundle attached to the release, not from
                                                        GitHub's list of attestations

`gh attestation verify` checks the signature, the certificate, the transparency log and the digest of the file, with
the certificate's identity pinned to the workflow `.github/workflows/image.yml` of dekajoule/oos at a release tag
(`--cert-identity-regex`; with `--tag` exactly that tag, `--cert-identity` and `--source-ref`) on GitHub's own runners.
This script then reads the certificate gh verified and refuses every other identity: the signing workflow and the
workflow that was started are exactly that file at a release tag `refs/tags/vX.Y.Z` of dekajoule/oos, the tag that was
pushed. A fork's workflow, a run on a branch and a run called from another workflow all fail. It adds to the Ed25519
signature of an update package (docs/update.md), which the scope checks itself; it does not replace it.

Exit 0 when every file passes, 1 when one does not, 2 for a wrong call or no `gh`. Needs the GitHub CLI, logged in
(`gh auth login`), and the network; reads the files only.
"""
import argparse
import json
import re
import shutil
import subprocess
import sys

REPO = "dekajoule/oos"
WORKFLOW = ".github/workflows/image.yml"
ISSUER = "https://token.actions.githubusercontent.com"
# ASCII digits only; the same pattern serves Python here and Go's RE2 in gh
TAG = r"v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?"
PREFIX = f"https://github.com/{REPO}/{WORKFLOW}@refs/tags/"
# the one identity a release is signed with: the release workflow at a release tag
IDENTITY = re.compile(re.escape(PREFIX) + f"({TAG})")


def refusal(cert, tag):
    """Why the certificate gh verified is not the release workflow's (at `tag`, when given), or None when it is."""
    san = cert.get("subjectAlternativeName", "")
    m = IDENTITY.fullmatch(san)
    if not m:
        return f"signed by {san or 'an unnamed identity'}, not by {REPO}/{WORKFLOW} at a release tag"
    if tag and m.group(1) != tag:
        return f"signed by the run of {m.group(1)}, not of {tag}"
    want = {
        "issuer": ISSUER,
        "buildSignerURI": san,
        # the workflow that was started: the release workflow itself, not one that called it
        "buildConfigURI": san,
        "sourceRepositoryURI": f"https://github.com/{REPO}",
        "sourceRepositoryRef": f"refs/tags/{m.group(1)}",
        "runnerEnvironment": "github-hosted",
    }
    for key, value in want.items():
        if cert.get(key) != value:
            return f"{key} is {cert.get(key)!r}, not {value!r}"
    return None


def verify(gh, path, tag=None, bundle=None):
    """(True, what signed it) or (False, why not) for one file."""
    cmd = [gh, "attestation", "verify", path, "--repo", REPO, "--cert-oidc-issuer", ISSUER,
           "--deny-self-hosted-runners", "--format", "json"]
    if tag:
        cmd += ["--cert-identity", PREFIX + tag, "--source-ref", f"refs/tags/{tag}"]
    else:
        cmd += ["--cert-identity-regex", f"^{IDENTITY.pattern}$"]
    if bundle:
        cmd += ["--bundle", bundle]
    r = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if r.returncode != 0:
        return False, (r.stderr.strip() or r.stdout.strip() or f"gh exited with {r.returncode}").splitlines()[-1]
    try:
        results = json.loads(r.stdout)
        certs = [x["verificationResult"]["signature"]["certificate"] for x in results]
    except (ValueError, KeyError, TypeError) as e:
        return False, f"cannot read what gh verified: {e}"
    if not certs:
        return False, "gh verified no attestation"
    # every attestation gh accepted has to be the release workflow's
    for cert in certs:
        why = refusal(cert, tag)
        if why:
            return False, why
    return True, certs[0]["subjectAlternativeName"]


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--tag", help="the release tag the run has to be of (vX.Y.Z)")
    p.add_argument("--bundle", help="a Sigstore bundle to verify with instead of GitHub's list of attestations")
    p.add_argument("files", nargs="+", metavar="FILE")
    args = p.parse_args(argv)
    if args.tag and not re.fullmatch(TAG, args.tag):
        p.error(f"--tag {args.tag}: not a release tag vX.Y.Z")
    gh = shutil.which("gh")
    if not gh:
        print("release-verify.py: needs the GitHub CLI `gh` (https://cli.github.com), logged in", file=sys.stderr)
        return 2
    failed = 0
    for f in args.files:
        ok, what = verify(gh, f, args.tag, args.bundle)
        print(f"{'OK  ' if ok else 'FAIL'} {f}: {what}")
        failed += not ok
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
