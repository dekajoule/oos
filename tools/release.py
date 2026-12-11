#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""release.py: the tags of a release and the maintainer's steps that publish one on GitHub (ADR 0119).

    tools/release.py kind TAG                         `final` (vX.Y.Z) or `rc` (vX.Y.Z-rc.N); exit 2 for any other tag
    tools/release.py status TAG                       draft, prerelease, latest and the checks below, changes nothing
    tools/release.py publish TAG [--latest] [--execute]
                                                      the draft becomes a published release: a release candidate as a
                                                      prerelease, never latest; a final release latest only with
                                                      --latest
    tools/release.py latest TAG [--execute]           this release becomes the latest one, a release candidate too:
                                                      it then is no prerelease any more
    tools/release.py public TAG                       SHA256SUMS and the .GEL downloaded without a login, compared

Without --execute, publish and latest only print the `gh release edit` they would run. Before either they check the
release: it exists, SHA256SUMS lists every file of it but the .sigstore.json bundles with the SHA-256 GitHub reports
for that file, and `tools/release-sources.sh check` finds every source file. GitHub's own rule for latest (the newest
by date and version) is never left to decide: every edit says `--latest` or `--latest=false`. Publishing stays the
maintainer's act; nothing here publishes by itself, and the release workflow only drafts.

The repository is $GH_REPO (default dekajoule/oos); `gh` acts with its login, or as the App through
`tools/as-agent.sh tools/release.py ...`. Exit 0 when the step passed or would pass, 1 when a check fails, 2 for a wrong
call. Python's standard library only.
"""
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FINAL = re.compile(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
RC = re.compile(FINAL.pattern + r"-rc\.([1-9][0-9]*)")
RC_LATEST = ("a release candidate as latest: /releases/latest, the install and update pages of the wiki and the "
             "kernel source of every CI image build then point to {tag}; it stops being a prerelease")


def kind(tag):
    """'final', 'rc', or None for a tag outside the scheme."""
    if FINAL.fullmatch(tag):
        return "final"
    if RC.fullmatch(tag):
        return "rc"
    return None


def repo():
    return os.environ.get("GH_REPO") or "dekajoule/oos"


def gh(*args):
    """The output of `gh ARGS` for the repository; CalledProcessError when it fails."""
    env = dict(os.environ, GH_REPO=repo())
    return subprocess.run(["gh", *args], env=env, check=True, capture_output=True,
                          text=True).stdout


def view(tag):
    """The release as GitHub reports it: isDraft, isPrerelease, assets [{name, digest}], latest (bool)."""
    r = json.loads(gh("release", "view", tag, "--json", "tagName,isDraft,isPrerelease,assets"))
    try:
        latest = json.loads(gh("release", "view", "--json", "tagName"))["tagName"]
    except subprocess.CalledProcessError:
        latest = None  # no published release yet
    r["latest"] = latest == tag
    return r


def sums_problems(text, assets):
    """What is wrong between the text of SHA256SUMS and the files of the release."""
    listed = {}
    for line in text.splitlines():
        m = re.fullmatch(r"([0-9a-f]{64}) [ *](.+)", line.strip())
        if m:
            listed[m.group(2)] = m.group(1)
    out = []
    names = {a["name"] for a in assets}
    for a in assets:
        n = a["name"]
        if n == "SHA256SUMS" or n.endswith(".sigstore.json"):
            continue
        if n not in listed:
            out.append(f"{n} is not in SHA256SUMS")
            continue
        digest = (a.get("digest") or "").removeprefix("sha256:")
        if digest and digest != listed[n]:
            out.append(f"{n}: GitHub reports SHA-256 {digest}, SHA256SUMS says {listed[n]}")
    out += [f"SHA256SUMS lists {n}, which the release does not have" for n in sorted(set(listed) - names)]
    return out


def checks(tag, r):
    """The problems that keep the release from being published or made latest; [] when there are none."""
    names = [a["name"] for a in r["assets"]]
    if "SHA256SUMS" not in names:
        return ["the release has no SHA256SUMS"]
    out = sums_problems(gh("release", "download", tag, "--pattern", "SHA256SUMS", "--output", "-"), r["assets"])
    s = subprocess.run([os.path.join(ROOT, "tools/release-sources.sh"), "check", tag], capture_output=True, text=True,
                       env=dict(os.environ, GH_REPO=repo()))
    if s.returncode:
        out += [line for line in (s.stdout + s.stderr).splitlines() if line.strip()] or ["release-sources.sh failed"]
    return out


def describe(tag, r):
    state = "draft" if r["isDraft"] else "published"
    return (f"{tag} ({kind(tag)}): {state}, {'a prerelease' if r['isPrerelease'] else 'no prerelease'}, "
            f"{'latest' if r['latest'] else 'not latest'}, {len(r['assets'])} files")


def edit_args(step, tag, r, want_latest):
    """(the `gh release edit` arguments, warnings) of a step, or raise ValueError why it cannot be taken."""
    k = kind(tag)
    if step == "publish":
        if not r["isDraft"]:
            raise ValueError(f"{tag} is published already; `latest` makes it the latest one")
        if k == "rc":
            if want_latest:
                raise ValueError("a release candidate is published as a prerelease; `latest` afterwards, on purpose")
            return ["--draft=false", "--prerelease", "--latest=false"], []
        return ["--draft=false", "--prerelease=false", "--latest" if want_latest else "--latest=false"], []
    # latest
    if r["isDraft"]:
        raise ValueError(f"{tag} is a draft: `publish` it first")
    warn = [RC_LATEST.format(tag=tag)] if k == "rc" else []
    return ["--prerelease=false", "--latest"], warn


def public(tag):
    """Download SHA256SUMS and the .GEL as anyone does, without a login; 0 when the .GEL matches its line."""
    base = os.environ.get("OOS_RELEASE_DOWNLOAD") or f"https://github.com/{repo()}/releases/download"
    url = f"{base}/{tag}/"
    with urllib.request.urlopen(url + "SHA256SUMS", timeout=60) as f:  # noqa: S310 - the release's own address
        sums = f.read().decode()
    gel = [line.split()[-1].lstrip("*") for line in sums.splitlines() if line.strip().endswith(".GEL")]
    if len(gel) != 1:
        print(f"release.py: SHA256SUMS of {tag} names {len(gel)} .GEL files, not one", file=sys.stderr)
        return 1
    want = next(line.split()[0] for line in sums.splitlines() if line.strip().endswith(gel[0]))
    h = hashlib.sha256()
    with urllib.request.urlopen(url + gel[0], timeout=600) as f:  # noqa: S310
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    if h.hexdigest() != want:
        print(f"{tag}: {gel[0]} downloaded without login has SHA-256 {h.hexdigest()}, SHA256SUMS says {want}")
        return 1
    print(f"{tag}: {gel[0]} downloaded without login matches SHA256SUMS ({want[:16]}...)")
    return 0


def main(argv):
    args = argv[1:]
    execute = "--execute" in args
    want_latest = "--latest" in args
    rest = [a for a in args if a not in ("--execute", "--latest")]
    usage = __doc__.strip().split("\n\n")[1]
    if len(rest) != 2 or rest[0] not in ("kind", "status", "publish", "latest", "public") or \
            ((execute or want_latest) and rest[0] in ("kind", "status", "public")) or \
            (want_latest and rest[0] == "latest"):
        print(usage, file=sys.stderr)
        return 2
    step, tag = rest
    k = kind(tag)
    if k is None:
        print(f"release.py: {tag} is no release tag: vX.Y.Z, or vX.Y.Z-rc.N for a release candidate (ADR 0119)",
              file=sys.stderr)
        return 2
    if step == "kind":
        print(k)
        return 0
    if step == "public":
        return public(tag)
    try:
        r = view(tag)
    except subprocess.CalledProcessError as e:
        print(f"release.py: no release {tag} in {repo()}: {e.stderr.strip()}", file=sys.stderr)
        return 1
    print(describe(tag, r))
    problems = checks(tag, r)
    for p in problems:
        print(f"  not ready: {p}")
    if step == "status":
        if not problems:
            print("  SHA256SUMS and the source files are complete")
        return 1 if problems else 0
    try:
        edit, warn = edit_args(step, tag, r, want_latest)
    except ValueError as e:
        print(f"release.py: {e}", file=sys.stderr)
        return 1
    for w in warn:
        print(f"  WARNING: {w}")
    if problems:
        print(f"release.py: nothing is changed while a check of {tag} fails", file=sys.stderr)
        return 1
    cmd = ["gh", "release", "edit", tag, "--repo", repo(), *edit]
    if not execute:
        print("would run: " + " ".join(cmd) + "\n(a dry run: --execute runs it)")
        return 0
    print("running: " + " ".join(cmd))
    gh("release", "edit", tag, *edit)
    print(describe(tag, view(tag)))
    print(f"Before anything announces it: tools/release.py public {tag} (the .GEL against SHA256SUMS, without login)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
