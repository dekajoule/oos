# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""Release candidates and the maintainer's steps of a release (ADR 0119): tools/release.py against a stand-in for `gh`
that keeps a made-up release in a file and changes it as `gh release edit` would; the release workflow's handling of a
release candidate; tools/changelog.py, which leaves changelog.d/ to the final release. No network."""
import hashlib
import importlib.util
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
_spec = importlib.util.spec_from_file_location("release", RELEASE)
release_py = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(release_py)

# `gh release view|download|edit` on $FAKE_GH/state.json: {"latest": tag or null, "releases": {tag: {isDraft,
# isPrerelease, assets: [{name, digest}], sums, body}}}. Every call goes to $FAKE_GH/calls as a JSON list, one per line.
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
                          "assets": r["assets"], "body": r.get("body", "")}))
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
        self.assertIn("stops being a prerelease for good", out)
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

    def test_the_notes_no_longer_ask_for_the_sources(self):
        r = release("v0.3.0-rc.1")
        r["body"] = "Changes\n\n" + release_py.STILL_TO_ADD + "\n\n```\nSHA256SUMS\n```\n"
        self.state({"v0.3.0-rc.1": r})
        code, out = self.run_("publish", "v0.3.0-rc.1", "--execute")
        self.assertEqual(code, 1)
        self.assertIn("the notes still say", out)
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

    def test_a_file_without_a_digest_is_not_taken_as_checked(self):
        r = release("v0.3.0")
        r["assets"][0]["digest"] = ""
        r["assets"][1]["digest"] = "sha1:" + "0" * 40
        self.state({"v0.3.0": r})
        code, out = self.run_("publish", "v0.3.0", "--execute")
        self.assertEqual(code, 1)
        self.assertIn("oos-0.3.0.img: GitHub reports no SHA-256 for it (no digest)", out)
        self.assertIn("oos-0.3.0.oosupd: GitHub reports no SHA-256 for it (sha1:", out)
        self.assertEqual(self.edits(), [])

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


class Tree(unittest.TestCase):
    """tools/release.py tree and notes on a made-up tree: the crates' version, changelog.d/, CHANGELOG.md."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="oos-tree-"))
        self.addCleanup(shutil.rmtree, self.root)
        (self.root / "changelog.d").mkdir()
        (self.root / "changelog.d/README.md").write_text("not a change\n")
        self.at("0.3.0")
        self.log("# Changelog\n\n## 0.2.3\n\nFixed:\n\n- old\n")

    def at(self, version, only=None):
        for c in release_py.CRATES:
            if only in (None, c):
                (self.root / c).mkdir(exist_ok=True)
                (self.root / c / "Cargo.toml").write_text(f'[package]\nname = "x"\nversion = "{version}"\n')

    def log(self, text):
        (self.root / "CHANGELOG.md").write_text(text)

    def change(self, name, item):
        (self.root / "changelog.d" / name).write_text(f"Fixed:\n\n- {item}\n")

    def problems(self, tag):
        return release_py.tree_problems(self.root, tag)

    def test_a_candidate_takes_the_crates_at_its_version_or_at_the_final_one(self):
        self.change("a.md", "a fix")
        self.assertEqual(self.problems("v0.3.0-rc.1"), [])
        self.at("0.3.0-rc.1")
        self.assertEqual(self.problems("v0.3.0-rc.1"), [])
        self.assertEqual(self.problems("v0.3.0-rc.2"), ["hal/Cargo.toml is not at version 0.3.0-rc.2 or 0.3.0",
                                                        "dsp/Cargo.toml is not at version 0.3.0-rc.2 or 0.3.0",
                                                        "ui/Cargo.toml is not at version 0.3.0-rc.2 or 0.3.0",
                                                        "fpgad/Cargo.toml is not at version 0.3.0-rc.2 or 0.3.0"])
        self.at("0.2.9")
        self.at("0.3.0", only="ui")
        self.assertEqual(len(self.problems("v0.3.0-rc.1")), 3, "another X.Y.Z is refused, crate by crate")

    def test_a_final_release_takes_only_its_version_and_an_empty_changelog_d(self):
        self.at("0.3.0-rc.1")
        self.log("# Changelog\n\n## 0.3.0\n\nAdded:\n\n- new\n\n## 0.2.3\n\nFixed:\n\n- old\n")
        self.assertEqual(self.problems("v0.3.0"), ["hal/Cargo.toml is not at version 0.3.0",
                                                   "dsp/Cargo.toml is not at version 0.3.0",
                                                   "ui/Cargo.toml is not at version 0.3.0",
                                                   "fpgad/Cargo.toml is not at version 0.3.0"])
        self.at("0.3.0")
        self.assertEqual(self.problems("v0.3.0"), [])
        self.assertEqual(release_py.notes(self.root, "v0.3.0"), "Added:\n\n- new\n")
        self.change("a.md", "late")
        self.assertIn("changelog.d/ still holds changes: run tools/changelog.py --release 0.3.0 first",
                      self.problems("v0.3.0"))

    def test_the_notes_of_a_candidate(self):
        # no change anywhere: the tag is refused
        self.assertEqual(len(self.problems("v0.3.0-rc.1")), 1)
        self.assertIn("no changes recorded for v0.3.0-rc.1", self.problems("v0.3.0-rc.1")[0])
        self.assertEqual(len(self.problems("v0.3.0")), 1, "a final release without its section too")
        # the changes in changelog.d/
        self.change("a.md", "a fix")
        n = release_py.notes(self.root, "v0.3.0-rc.1")
        self.assertTrue(n.startswith("A release candidate of 0.3.0, to try before the release"), n)
        self.assertTrue(n.endswith("\n\nFixed:\n\n- a fix\n"), n)
        self.assertNotIn("Unreleased", n)
        # the version pull request came first: its section, and what came after it
        self.log("# Changelog\n\n## 0.3.0\n\nAdded:\n\n- new\n\n## 0.2.3\n\nFixed:\n\n- old\n")
        n = release_py.notes(self.root, "v0.3.0-rc.2")
        self.assertTrue(n.endswith("\n\nAdded:\n\n- new\n\nFixed:\n\n- a fix\n"), n)
        os.remove(self.root / "changelog.d/a.md")
        self.assertTrue(release_py.notes(self.root, "v0.3.0-rc.2").endswith("\n\nAdded:\n\n- new\n"))
        self.assertNotIn("old", release_py.notes(self.root, "v0.3.0-rc.2"))


    def release_pr(self, version):
        """What `tools/changelog.py --release` does in the version pull request, on this tree."""
        cl = release_py.changelog
        changes = cl.fragments(self.root)
        lines = cl.released((self.root / "CHANGELOG.md").read_text(), changes, version)
        self.log("\n".join(lines) + "\n")
        for name, _, _ in changes:
            os.remove(self.root / "changelog.d" / name)

    def test_a_fix_after_the_version_pull_request_goes_into_its_section(self):
        # the version pull request before the first candidate, a fix after it, then the final release
        self.change("a.md", "early fix A")
        self.release_pr("0.3.0")
        self.assertIn("early fix A", release_py.notes(self.root, "v0.3.0-rc.1"))
        self.change("b.md", "late fix B")
        self.change("c.md", "early fix A")  # the same item again is not repeated
        n = release_py.notes(self.root, "v0.3.0-rc.2")
        self.assertIn("early fix A", n)
        self.assertIn("late fix B", n)
        self.assertIn("changelog.d/ still holds changes", " ".join(self.problems("v0.3.0")))
        self.release_pr("0.3.0")
        self.assertEqual(self.problems("v0.3.0"), [])
        log = (self.root / "CHANGELOG.md").read_text()
        self.assertEqual(log.split("\n").count("## 0.3.0"), 1, log)
        self.assertEqual(release_py.notes(self.root, "v0.3.0"), "Fixed:\n\n- early fix A\n- late fix B\n")
        self.assertTrue(log.endswith("## 0.2.3\n\nFixed:\n\n- old\n"), log)

    def test_only_a_whole_item_counts_as_there(self):
        cl = release_py.changelog
        old = ("# Changelog\n\n## 0.3.0\n\nReleased soon.\n\nFixed:\n\n- early fix A\n- a long item\n  on two lines\n"
               "- an item\n\n  with an empty line\n\n## 0.2.3\n\nFixed:\n\n- old\n")
        for name, part, text in (("1.md", "Fixed:", "- early fix"),            # a part of an item is not the item
                                 ("2.md", "Added:", "- early fix A"),          # the same text in another part
                                 ("3.md", "Fixed:", "- a long item on two\n  lines"),  # the same item, other lines
                                 ("4.md", "Fixed:", "- a long item\n  on two lines and more"),
                                 ("5.md", "Fixed:", "- early fix A\n- late fix B"),
                                 ("6.md", "Fixed:", "- an item\n\n  with an empty line")):  # as parse() lets it
            (self.root / "changelog.d" / name).write_text(f"{part}\n\n{text}\n")
        lines = cl.released(old, cl.fragments(self.root), "0.3.0")
        section = lines[lines.index("## 0.3.0"):lines.index("## 0.2.3")]
        self.assertEqual(section, ["## 0.3.0", "", "Released soon.", "", "Added:", "", "- early fix A", "",
                                   "Fixed:", "", "- early fix A", "- a long item", "  on two lines", "- an item", "",
                                   "  with an empty line", "- early fix",
                                   "- a long item", "  on two lines and more", "- late fix B", ""])

    def test_a_section_that_is_not_clear_is_refused(self):
        cl = release_py.changelog
        self.change("a.md", "fix")
        changes = cl.fragments(self.root)
        old = "# Changelog\n\n## 0.3.0\n\nAdded:\n\n- new\n\n## 0.2.3\n\nFixed:\n\n- old\n"
        for text, why in ((old.replace("## 0.3.0", "## Unreleased\n\n## 0.3.0"), "both"),
                          (old, "not the newest"),
                          (old.replace("## 0.2.3", "## 0.3.0"), "there twice")):
            version = "0.2.3" if why == "not the newest" else "0.3.0"
            with self.assertRaises(ValueError) as e:
                cl.released(text, changes, version)
            self.assertIn(why, str(e.exception))
        # a new version above the newest release, as before
        self.assertEqual(cl.released(old, changes, "0.3.1")[:6], ["# Changelog", "", "## 0.3.1", "", "Fixed:", ""])


class Workflow(unittest.TestCase):
    """The draft of a release candidate is a prerelease and never latest; the latest release, which the image build
    reads the kernel source from, is GitHub's, which is never a draft or a prerelease."""

    def setUp(self):
        self.text = IMAGE_YML.read_text()
        self.job = self.text[self.text.index("\n  draft-release:\n"):]

    def test_the_draft_of_a_release_candidate_is_a_prerelease(self):
        draft = self.job[self.job.index("- name: The draft"):]
        self.assertIn("KIND: ${{ steps.tag.outputs.kind }}", draft)
        self.assertIn('[ "$KIND" = rc ] && rc=(--prerelease --latest=false)', draft)
        self.assertIn('--draft --verify-tag "${rc[@]}"', draft)
        self.assertNotIn("--draft=false", self.text, "the workflow never publishes")

    def test_the_tag_and_the_tree_are_checked_before_anything_is_signed(self):
        at = [self.job.index(s) for s in ('kind=$(python3 -I tools/release.py tree "$TAG") || {',
                                          'echo "kind=$kind" >> "$GITHUB_OUTPUT"', "id: image-provenance",
                                          "secrets.OOS_RELEASE_KEY", 'python3 -I tools/release.py notes "$TAG"',
                                          "id: provenance")]
        self.assertEqual(at, sorted(at))
        self.assertIn(f'echo "{release_py.STILL_TO_ADD}"', self.job, "the line release.py publish looks for")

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
