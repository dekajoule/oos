# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""Release candidates and the maintainer's steps of a release (ADR 0119): tools/release.py against a stand-in for `gh`
that keeps a made-up release in a file and changes it as `gh release edit` would; the release workflow's handling of a
release candidate; tools/changelog.py, which leaves changelog.d/ to the final release. No network."""
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RELEASE = ROOT / "tools/release.py"
IMAGE_YML = ROOT / ".github/workflows/image.yml"

# `gh release view|download|edit` on $FAKE_GH/state.json: {"latest": tag or null, "releases": {tag: {isDraft,
# isPrerelease, assets: [{name, digest}], sums}}}. Every call goes to $FAKE_GH/calls as a JSON list, one per line.
FAKE_GH = r'''#!/usr/bin/env python3
import json, os, sys
d = os.environ["FAKE_GH"]
a = sys.argv[1:]
with open(os.path.join(d, "calls"), "a") as f:
    f.write(json.dumps(a) + "\n")
with open(os.path.join(d, "state.json")) as f:
    st = json.load(f)
if a[:2] == ["release", "view"]:
    if a[2].startswith("-"):
        if not st["latest"]:
            sys.exit("release not found")
        print(json.dumps({"tagName": st["latest"]}))
        sys.exit(0)
    r = st["releases"].get(a[2])
    if r is None:
        sys.exit("release not found")
    if "--jq" in a:  # tools/release-sources.sh: .assets[].name
        print("\n".join(x["name"] for x in r["assets"]))
    else:
        print(json.dumps({"tagName": a[2], "isDraft": r["isDraft"], "isPrerelease": r["isPrerelease"],
                          "assets": r["assets"]}))
elif a[:2] == ["release", "download"]:
    sys.stdout.write(st["releases"][a[2]]["sums"])
elif a[:2] == ["release", "edit"]:
    r = st["releases"][a[2]]
    for x in a[3:]:
        if x.startswith("--draft"):
            r["isDraft"] = not x.endswith("=false")
        if x.startswith("--prerelease"):
            r["isPrerelease"] = not x.endswith("=false")
        if x == "--latest":
            st["latest"] = a[2]
    with open(os.path.join(d, "state.json"), "w") as f:
        json.dump(st, f)
else:
    sys.exit(9)
'''


def source_names():
    """One file name for each name or pattern of `tools/release-sources.sh list`, SHA256SUMS left out."""
    out = subprocess.run([ROOT / "tools/release-sources.sh", "list"], capture_output=True, text=True, check=True)
    return [n.split("|")[0].replace("[0-9]", "1").replace("*", "1") for n in out.stdout.split() if n != "SHA256SUMS"]


def sha(name):
    return hashlib.sha256(name.encode()).hexdigest()


def release(tag, draft=True, prerelease=None, drop=(), wrong=(), sums_file=True):
    """A release as the workflow drafts it and the maintainer completes it: its files, their checksums in SHA256SUMS
    (each file's content is its own name), the source files; `drop` leaves files out, `wrong` lists a wrong sum,
    `sums_file` False leaves SHA256SUMS itself out."""
    v = tag[1:]
    built = [f"oos-{v}.img", f"oos-{v}.oosupd", "DHO800_DHO900_OOS_Install.GEL"]
    names = [n for n in built + source_names() if n not in drop]
    sums = "".join(f"{sha(n + 'x') if n in wrong else sha(n)}  {n}\n" for n in names)
    assets = [{"name": n, "digest": "sha256:" + sha(n)} for n in names]
    assets += [{"name": f"oos-{v}.sigstore.json", "digest": ""}] + [{"name": "SHA256SUMS", "digest": ""}] * sums_file
    return {"isDraft": draft, "isPrerelease": "-rc." in tag if prerelease is None else prerelease, "assets": assets,
            "sums": sums}


class Steps(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="oos-release-"))
        self.addCleanup(shutil.rmtree, self.dir)
        bin_ = self.dir / "bin"
        bin_.mkdir()
        (bin_ / "gh").write_text(FAKE_GH.replace("/usr/bin/env python3", sys.executable))
        (bin_ / "gh").chmod(0o755 | stat.S_IEXEC)
        self.env = dict(os.environ, FAKE_GH=str(self.dir), PATH=f"{bin_}:{os.environ['PATH']}", GH_REPO="x/oos")

    def state(self, releases, latest="v0.2.3"):
        (self.dir / "state.json").write_text(json.dumps({"latest": latest, "releases": releases}))

    def run_(self, *args):
        p = subprocess.run([sys.executable, "-I", RELEASE, *args], env=self.env, capture_output=True, text=True)
        return p.returncode, p.stdout + p.stderr

    def edits(self):
        calls = (self.dir / "calls").read_text().splitlines() if (self.dir / "calls").exists() else []
        return [json.loads(c)[3:] for c in calls if json.loads(c)[:2] == ["release", "edit"]]

    def now(self, tag):
        st = json.loads((self.dir / "state.json").read_text())
        r = st["releases"][tag]
        return r["isDraft"], r["isPrerelease"], st["latest"] == tag

    def test_the_tags_of_a_release(self):
        for tag, kind in (("v0.3.0", "final"), ("v10.0.12", "final"), ("v0.3.0-rc.1", "rc"), ("v1.0.0-rc.12", "rc")):
            self.assertEqual(self.run_("kind", tag), (0, kind + "\n"), tag)
        for tag in ("0.3.0", "v0.3", "v0.3.0-rc", "v0.3.0-rc.0", "v0.3.0-rc.01", "v0.3.0-beta.1", "v01.2.3",
                    "v0.3.0-rc.1+b2", "v0.3.0-RC.1", "v0.3.0 "):
            code, out = self.run_("kind", tag)
            self.assertEqual(code, 2, tag)
            self.assertIn("no release tag", out)

    def test_a_release_candidate_is_published_as_a_prerelease_never_latest(self):
        self.state({"v0.3.0-rc.1": release("v0.3.0-rc.1")})
        code, out = self.run_("publish", "v0.3.0-rc.1")
        self.assertEqual(code, 0, out)
        self.assertIn("would run: gh release edit v0.3.0-rc.1 --repo x/oos --draft=false --prerelease --latest=false",
                      out)
        self.assertEqual(self.edits(), [], "a dry run changes nothing")
        self.assertEqual(self.run_("publish", "v0.3.0-rc.1", "--latest")[0], 1, "latest is a step of its own")
        code, out = self.run_("publish", "v0.3.0-rc.1", "--execute")
        self.assertEqual(code, 0, out)
        self.assertEqual(self.edits(), [["--draft=false", "--prerelease", "--latest=false"]])
        self.assertEqual(self.now("v0.3.0-rc.1"), (False, True, False))
        self.assertIn("tools/release.py public v0.3.0-rc.1", out)

    def test_a_final_release_is_latest_only_when_asked(self):
        self.state({"v0.3.0": release("v0.3.0"), "v0.3.1": release("v0.3.1")})
        self.assertEqual(self.run_("publish", "v0.3.0", "--execute")[0], 0)
        self.assertEqual(self.run_("publish", "v0.3.1", "--latest", "--execute")[0], 0)
        self.assertEqual(self.edits(), [["--draft=false", "--prerelease=false", "--latest=false"],
                                        ["--draft=false", "--prerelease=false", "--latest"]])
        self.assertEqual((self.now("v0.3.0"), self.now("v0.3.1")), ((False, False, False), (False, False, True)))
        code, out = self.run_("publish", "v0.3.1")
        self.assertEqual(code, 1)
        self.assertIn("published already", out)

    def test_a_release_candidate_becomes_latest_on_purpose_with_a_warning(self):
        self.state({"v0.3.0-rc.2": release("v0.3.0-rc.2", draft=False)})
        code, out = self.run_("latest", "v0.3.0-rc.2")
        self.assertEqual(code, 0, out)
        self.assertIn("WARNING: a release candidate as latest", out)
        self.assertIn("kernel source", out)
        self.assertIn("--prerelease=false --latest", out)
        self.assertEqual(self.edits(), [])
        self.assertEqual(self.run_("latest", "v0.3.0-rc.2", "--execute")[0], 0)
        self.assertEqual(self.now("v0.3.0-rc.2"), (False, False, True))

    def test_latest_goes_back_to_an_older_final_release_and_never_to_a_draft(self):
        self.state({"v0.2.2": release("v0.2.2", draft=False), "v0.3.0-rc.3": release("v0.3.0-rc.3")})
        code, out = self.run_("latest", "v0.2.2", "--execute")
        self.assertEqual(code, 0, out)
        self.assertNotIn("WARNING", out)
        self.assertEqual(self.now("v0.2.2"), (False, False, True))
        code, out = self.run_("latest", "v0.3.0-rc.3", "--execute")
        self.assertEqual(code, 1)
        self.assertIn("is a draft", out)

    def test_nothing_changes_while_a_check_fails(self):
        self.state({
            "v0.3.0": release("v0.3.0", drop=[source_names()[0]]),
            "v0.3.1": release("v0.3.1", wrong=["oos-0.3.1.oosupd"]),
            "v0.3.2": release("v0.3.2", sums_file=False),
        })
        for tag, why in (("v0.3.0", "missing in v0.3.0: " + source_names()[0]),
                         ("v0.3.1", "oos-0.3.1.oosupd: GitHub reports SHA-256"),
                         ("v0.3.2", "no SHA256SUMS")):
            code, out = self.run_("publish", tag, "--latest", "--execute")
            self.assertEqual(code, 1, tag)
            self.assertIn(why, out)
            self.assertIn("nothing is changed", out)
            self.assertEqual(self.run_("status", tag)[0], 1)
        self.assertEqual(self.edits(), [])

    def test_a_file_the_sums_do_not_list_and_a_line_without_a_file(self):
        r = release("v0.3.0")
        r["assets"].append({"name": "extra.bin", "digest": "sha256:" + sha("extra.bin")})
        r["sums"] += f"{sha('gone')}  gone.tar.xz\n"
        self.state({"v0.3.0": r})
        code, out = self.run_("status", "v0.3.0")
        self.assertEqual(code, 1)
        self.assertIn("extra.bin is not in SHA256SUMS", out)
        self.assertIn("lists gone.tar.xz", out)

    def test_status_says_what_it_finds(self):
        self.state({"v0.2.3": release("v0.2.3", draft=False)})
        code, out = self.run_("status", "v0.2.3")
        self.assertEqual(code, 0, out)
        self.assertIn("v0.2.3 (final): published, no prerelease, latest", out)
        self.assertEqual(self.run_("status", "v0.9.9")[0], 1, "no such release")
        self.assertEqual(self.run_("status", "v0.2.3", "--execute")[0], 2)

    def test_public_compares_the_install_file_with_its_line(self):
        rel = self.dir / "dl" / "v0.3.0"
        rel.mkdir(parents=True)
        (rel / "DHO800_DHO900_OOS_Install.GEL").write_bytes(b"gel")
        (rel / "SHA256SUMS").write_text(f"{hashlib.sha256(b'gel').hexdigest()}  DHO800_DHO900_OOS_Install.GEL\n"
                                        f"{sha('a')}  oos-0.3.0.img\n")
        self.env["OOS_RELEASE_DOWNLOAD"] = (self.dir / "dl").as_uri()
        code, out = self.run_("public", "v0.3.0")
        self.assertEqual((code, "matches SHA256SUMS" in out), (0, True), out)
        (rel / "DHO800_DHO900_OOS_Install.GEL").write_bytes(b"other")
        code, out = self.run_("public", "v0.3.0")
        self.assertEqual(code, 1)
        self.assertIn("SHA256SUMS says", out)


class Workflow(unittest.TestCase):
    """The draft of a release candidate is a prerelease and never latest; the latest release, which the image build
    reads the kernel source from, is GitHub's, which is never a draft or a prerelease."""

    def setUp(self):
        self.text = IMAGE_YML.read_text()
        self.job = self.text[self.text.index("\n  draft-release:\n"):]

    def test_the_draft_of_a_release_candidate_is_a_prerelease(self):
        draft = self.job[self.job.index("- name: The draft"):]
        self.assertIn('[ "$(python3 -I tools/release.py kind "$TAG")" = rc ] && rc=(--prerelease --latest=false)',
                      draft)
        self.assertIn('--draft --verify-tag "${rc[@]}"', draft)
        self.assertNotIn("--draft=false", self.text, "the workflow never publishes")

    def test_a_tag_outside_the_scheme_is_no_release_and_a_candidate_keeps_changelog_d(self):
        self.assertIn('kind=$(python3 -I tools/release.py kind "$TAG") || {', self.job)
        self.assertIn('if [ "$kind" = final ] && ls changelog.d/*.md', self.job)
        self.assertIn("python3 -I tools/changelog.py | sed '1,2d'", self.job)

    def test_the_kernel_source_comes_from_the_latest_release(self):
        step = re.search(r"run: (gh release download[^\n]*)", self.text).group(1)
        self.assertNotIn("v0.", step)
        self.assertEqual(step.split()[3], "--repo", "no tag: GitHub's latest release, never a prerelease")

    def test_changelog_leaves_the_changes_of_a_release_candidate(self):
        p = subprocess.run([sys.executable, "-I", ROOT / "tools/changelog.py", "--release", "0.3.0-rc.1"],
                           capture_output=True, text=True)
        self.assertEqual(p.returncode, 1)
        self.assertIn("release candidate", p.stderr)


if __name__ == "__main__":
    unittest.main()
