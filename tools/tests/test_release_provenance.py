# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""The provenance of a release (ADR 0103): tools/release-verify.py against a stand-in for `gh` that verifies only when
the identity asked for is the one it was told signed, and answers with a certificate made up here;
tools/release-sources.sh sums, which names the source archives the release workflow attests, in a tree made up here;
the guard of the job that signs. No network."""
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
VERIFY = ROOT / "tools/release-verify.py"
SOURCES = ROOT / "tools/release-sources.sh"
IMAGE_YML = ROOT / ".github/workflows/image.yml"
GOOD = "https://github.com/dekajoule/oos/.github/workflows/image.yml@refs/tags/v0.2.4"
IDENTITY_RE = r"^https://github\.com/dekajoule/oos/\.github/workflows/image\.yml@refs/tags/" \
    r"(v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?)$"
# `gh attestation verify ...`: the attestation's certificate names the identity in $FAKE_GH/signer. It fails, as gh
# does, unless `--cert-identity` is that identity or `--cert-identity-regex` matches it (as an ERE), and
# `--source-ref`, when given, is its ref; `--signer-workflow` is never expected. Else it prints $FAKE_GH/answer.json as
# what it verified. Every call goes to $FAKE_GH/calls, one argument per line, an empty line after each call.
FAKE_GH = r'''#!/bin/sh
printf '%s\n' "$@" "" >> "$FAKE_GH/calls"
[ "$1 $2" = "attestation verify" ] || exit 9
san=$(cat "$FAKE_GH/signer")
ok=0
while [ $# -gt 0 ]; do
	case $1 in
	--signer-workflow) exit 8 ;;
	--cert-identity) [ "$2" = "$san" ] && ok=1; shift ;;
	--cert-identity-regex) printf '%s\n' "$san" | grep -Eq -- "$2" && ok=1; shift ;;
	--source-ref) [ "${san##*@}" = "$2" ] || ok=-9; shift ;;
	esac
	shift
done
[ "$ok" = 1 ] || { echo 'Error: verifying with issuer "sigstore.dev"' >&2; exit 1; }
cat "$FAKE_GH/answer.json"
'''


def cert(san=GOOD, **over):
    tag_ref = san.rsplit("@", 1)[-1]
    c = {
        "subjectAlternativeName": san,
        "issuer": "https://token.actions.githubusercontent.com",
        "buildSignerURI": san,
        "buildConfigURI": san,
        "sourceRepositoryURI": "https://github.com/dekajoule/oos",
        "sourceRepositoryRef": tag_ref,
        "runnerEnvironment": "github-hosted",
    }
    c.update(over)
    return c


class GhStandIn(unittest.TestCase):
    """release-verify.py against the stand-in for `gh`, on a file of a temporary directory."""

    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.dir = Path(work.name)
        (self.dir / "bin").mkdir()
        gh = self.dir / "bin/gh"
        gh.write_text(FAKE_GH)
        gh.chmod(gh.stat().st_mode | stat.S_IXUSR)
        self.file = self.dir / "oos-0.2.4.oosupd"
        self.file.write_bytes(b"package\n")
        self.attested(GOOD, [cert()])

    def attested(self, signer, certs):
        """The stand-in's attestation: signed by the identity `signer`, gh answering with these certificates."""
        (self.dir / "signer").write_text(signer)
        answer = [{"verificationResult": {"signature": {"certificate": c}}} for c in certs]
        (self.dir / "answer.json").write_text(json.dumps(answer))

    def run_verify(self, *args, path=None):
        env = dict(os.environ, FAKE_GH=str(self.dir),
                   PATH=path if path is not None else f"{self.dir / 'bin'}:{os.environ['PATH']}")
        return subprocess.run([sys.executable, "-I", str(VERIFY), *args], capture_output=True, text=True, env=env,
                              check=False)

    def calls(self):
        text = (self.dir / "calls").read_text()
        return [c.split("\n") for c in text.split("\n\n") if c]


class ReleaseVerifyTests(GhStandIn):
    def test_the_release_workflow_at_a_tag_passes(self):
        r = self.run_verify(str(self.file))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("OK", r.stdout)
        args = self.calls()[0]
        self.assertEqual(args[:3], ["attestation", "verify", str(self.file)])
        for flag, value in (("--repo", "dekajoule/oos"), ("--cert-identity-regex", IDENTITY_RE),
                            ("--cert-oidc-issuer", "https://token.actions.githubusercontent.com"),
                            ("--format", "json")):
            self.assertEqual(args[args.index(flag) + 1], value)
        self.assertIn("--deny-self-hosted-runners", args)
        self.assertNotIn("--source-ref", args)

    def test_another_signing_identity_fails_in_gh(self):
        for signer in ("https://github.com/yottabytesolutions/oos/.github/workflows/release.yml@refs/tags/v0.2.2",
                       "https://github.com/dekajoule/oos/.github/workflows/ci.yml@refs/tags/v0.2.4",
                       "https://github.com/dekajoule/oos/.github/workflows/image.yml@refs/heads/main",
                       "https://github.com/dekajoule/oos/.github/workflows/image.yml@refs/tags/v0.2.4x"):
            self.attested(signer, [cert()])
            r = self.run_verify(str(self.file))
            self.assertEqual(r.returncode, 1, signer)
            self.assertIn("FAIL", r.stdout)
            self.assertIn("verifying with issuer", r.stdout)

    def test_an_identity_gh_let_through_is_refused(self):
        wrong = {
            "a branch": cert("https://github.com/dekajoule/oos/.github/workflows/image.yml@refs/heads/main"),
            "a fork": cert("https://github.com/yottabytesolutions/oos/.github/workflows/release.yml@refs/tags/v0.2.2"),
            "another file": cert("https://github.com/dekajoule/oos/.github/workflows/image.yml.bak@refs/tags/v0.2.4"),
            "a caller": cert(buildConfigURI=GOOD.replace("image.yml", "weekly.yml")),
            "another signer": cert(buildSignerURI=GOOD.replace("image.yml", "weekly.yml")),
            "another repository": cert(sourceRepositoryURI="https://github.com/someone/oos"),
            "a self-hosted runner": cert(runnerEnvironment="self-hosted"),
            "another issuer": cert(issuer="https://example.invalid"),
            "another ref": cert(sourceRepositoryRef="refs/heads/main"),
        }
        for what, c in wrong.items():
            self.attested(GOOD, [cert(), c])
            r = self.run_verify(str(self.file))
            self.assertEqual(r.returncode, 1, what)
            self.assertIn("FAIL", r.stdout, what)

    def test_no_attestation_fails(self):
        self.attested(GOOD, [])
        r = self.run_verify(str(self.file))
        self.assertEqual(r.returncode, 1)
        self.assertIn("no attestation", r.stdout)

    def test_tag_and_bundle_are_passed_and_the_tag_is_held(self):
        r = self.run_verify("--tag", "v0.2.4", "--bundle", "b.sigstore.json", str(self.file))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        args = self.calls()[0]
        self.assertEqual(args[args.index("--cert-identity") + 1], GOOD)
        self.assertNotIn("--cert-identity-regex", args)
        self.assertEqual(args[args.index("--source-ref") + 1], "refs/tags/v0.2.4")
        self.assertEqual(args[args.index("--bundle") + 1], "b.sigstore.json")
        # gh refuses the identity of another tag; should it not, the certificate's tag is held too
        r = self.run_verify("--tag", "v0.2.5", str(self.file))
        self.assertEqual(r.returncode, 1)
        self.assertIn("verifying with issuer", r.stdout)
        self.attested(GOOD.replace("v0.2.4", "v0.2.5"), [cert()])
        r = self.run_verify("--tag", "v0.2.5", str(self.file))
        self.assertEqual(r.returncode, 1)
        self.assertIn("not of v0.2.5", r.stdout)
        for wrong in ("main", "v1.2", "v\u0661.2.3"):
            self.assertEqual(self.run_verify("--tag", wrong, str(self.file)).returncode, 2, wrong)

    def test_every_file_is_checked_and_one_failure_fails(self):
        other = self.dir / "SHA256SUMS"
        other.write_text("sums\n")
        r = self.run_verify(str(self.file), str(other))
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(len(self.calls()), 2)
        self.attested(GOOD, [cert("https://github.com/dekajoule/oos/.github/workflows/image.yml@refs/heads/x")])
        r = self.run_verify(str(self.file), str(other))
        self.assertEqual(r.returncode, 1)
        self.assertEqual(r.stdout.count("FAIL"), 2)

    def test_without_gh(self):
        r = self.run_verify(str(self.file), path=str(self.dir / "nothing"))
        self.assertEqual(r.returncode, 2)
        self.assertIn("gh", r.stderr)


class ReleaseStatementTests(GhStandIn):
    """A package with a release statement (ADR 0106): its attestation line names the bundle of its image, which has to
    attest that image for the statement's tag."""

    def setUp(self):
        super().setUp()
        self.image = b"ANDROID! an image"
        self.bundle = self.dir / "oos-0.2.4.img.sigstore.json"
        self.bundle.write_text('{"made": "up"}')
        self.package()

    def package(self, release="v0.2.4", attestation=None, image=None):
        att = attestation or hashlib.sha256(self.bundle.read_bytes()).hexdigest()
        header = (f"OOS-UPDATE 1\ntarget dho900-recovery\nbuild 20261207-120000\nkernel 6.12.115+\n"
                  f"size {len(self.image)}\nsha256 {hashlib.sha256(self.image).hexdigest()}\ntrial kexec\n"
                  f"release {release}\nattestation {att}\nrsig {'0' * 16} {'0' * 128}\nkey {'1' * 16}\n"
                  f"sig {'2' * 128}\n\n")
        self.file.write_bytes(header.encode() + (image or self.image))

    def test_the_statement_is_held_to_the_image_bundle(self):
        r = self.run_verify(str(self.file))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("release statement v0.2.4: its attestation attests the image", r.stdout)
        package, image = self.calls()
        self.assertEqual(package[2], str(self.file))
        self.assertTrue(image[2].endswith("oos-0.2.4.img"), image)
        self.assertEqual(image[image.index("--bundle") + 1], str(self.bundle))
        self.assertEqual(image[image.index("--cert-identity") + 1], GOOD)

    def test_a_statement_that_does_not_hold_fails(self):
        for what, kwargs, why in (
            ("another bundle", {"attestation": "ab" * 32}, "names attestation abababab"),
            ("another image", {"image": b"ANDROID! other"}, "not the one the header names"),
            ("another tag", {"release": "v0.2.5"}, "no bundle"),
            ("no tag", {"release": "main"}, "not a release tag"),
        ):
            self.package(**kwargs)
            r = self.run_verify(str(self.file))
            self.assertEqual(r.returncode, 1, what)
            self.assertIn(why, r.stdout, what)
        self.package()
        self.assertIn("says v0.2.4, not v0.2.5", self.run_verify("--tag", "v0.2.5", str(self.file)).stdout)
        # a bundle given by hand, of another tag's run: gh refuses the identity of the statement's tag
        other = self.dir / "other.json"
        other.write_bytes(self.bundle.read_bytes())
        self.attested(GOOD.replace("v0.2.4", "v0.2.5"), [cert()])
        r = self.run_verify("--image-bundle", str(other), str(self.file))
        self.assertEqual(r.returncode, 1)
        self.assertIn("FAIL", r.stdout)
        self.assertIn(str(other), self.calls()[-1])

    def test_a_package_without_a_statement_is_checked_as_before(self):
        self.file.write_bytes(b"OOS-UPDATE 1\ntarget dho900-recovery\nkey 1\nsig 2\n\nimage")
        r = self.run_verify(str(self.file))
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(len(self.calls()), 1)
        self.assertNotIn("statement", r.stdout)


class ReleaseSourcesSumsTests(unittest.TestCase):
    """`sums` in a tree of its own: the script, a kernel base and a deps.lock with made-up archives and checksums."""

    ARCHIVES = {"linux-6.1-base.tar.xz": b"kernel", "one-1.0.tar.gz": b"one", "mesa-26.0.8.tar.xz": b"mesa",
                "fix.patch": b"patch"}

    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        for d in ("tools", "kernel", "rootfs", "a", "b"):
            (self.root / d).mkdir()
        shutil.copy2(SOURCES, self.root / "tools")
        h = {n: hashlib.sha256(d).hexdigest() for n, d in self.ARCHIVES.items()}
        (self.root / "kernel/base.sha256").write_text(f"{h['linux-6.1-base.tar.xz']}  src/linux-6.1-base.tar.xz\n")
        (self.root / "rootfs/deps.lock").write_text(
            "# name version sha256 url\n"
            f"one 1.0 {h['one-1.0.tar.gz']} https://example.invalid/one-1.0.tar.gz\n"
            f"mesa 26.0.8 {h['mesa-26.0.8.tar.xz']} https://example.invalid/mesa-26.0.8.tar.xz\n"
            f"fix 1.0 {h['fix.patch']} https://example.invalid/fix.patch\n"
            f"hostapd 2.11 {'0' * 64} https://example.invalid/hostapd-2.11.tar.gz\n")
        for n, d in self.ARCHIVES.items():
            (self.root / ("a" if n.startswith("linux") else "b") / n).write_bytes(d)
        # neither is the release's: a stray archive and a SHA256SUMS of the folder
        (self.root / "b/stray-1.0.tar.gz").write_bytes(b"not listed")
        (self.root / "b/SHA256SUMS").write_text("not the release's\n")

    def sums(self):
        return subprocess.run([str(self.root / "tools/release-sources.sh"), "sums", str(self.root / "a"),
                               str(self.root / "b")], capture_output=True, text=True, check=False)

    def test_every_pinned_archive_with_its_checksum(self):
        r = self.sums()
        self.assertEqual(r.returncode, 0, r.stderr)
        want = sorted(f"{hashlib.sha256(d).hexdigest()}  {n}" for n, d in self.ARCHIVES.items())
        self.assertEqual(sorted(r.stdout.splitlines()), want)
        self.assertEqual(r.stderr, "")

    def test_a_missing_archive_fails(self):
        (self.root / "b/fix.patch").unlink()
        r = self.sums()
        self.assertEqual(r.returncode, 1)
        self.assertIn("no file for fix.patch", r.stderr)

    def test_an_archive_unlike_its_pin_fails(self):
        (self.root / "b/one-1.0.tar.gz").write_bytes(b"other bytes")
        r = self.sums()
        self.assertEqual(r.returncode, 1)
        self.assertIn("one-1.0.tar.gz has SHA-256", r.stderr)
        self.assertNotIn("one-1.0.tar.gz", r.stdout)


def guard_of(job):
    """The `if:` of a job in image.yml's text, a plain line or a folded block (`>-`), as one expression."""
    lines = job.splitlines()
    i = next(n for n, line in enumerate(lines) if line.startswith("    if:"))
    head = lines[i][len("    if:"):].strip()
    if head != ">-":
        return head
    block = []
    for line in lines[i + 1:]:
        if not line.startswith("      "):
            break
        block.append(line.strip())
    return " ".join(block)


def evaluate(expr, github):
    """The guard's expression with GitHub's `==`, `&&`, `startsWith` and `format` for a made-up github context; only
    these, so a new construct fails the test instead of being guessed."""
    py = re.sub(r"\bgithub\.([a-z_]+)", r'github["\1"]', expr).replace("&&", " and ")
    if re.search(r"\|\||!|\$\{\{", py):
        raise ValueError(f"not understood: {expr}")
    funcs = {"startsWith": lambda s, p: s.lower().startswith(p.lower()),
             "format": lambda f, *a: re.sub(r"\{(\d+)\}", lambda m: str(a[int(m.group(1))]), f)}
    return eval(py, {"__builtins__": {}}, {"github": github, **funcs})  # noqa: S307 - the tree's own text


class SigningJobTests(unittest.TestCase):
    """draft-release holds the signing token. In a call (workflow_call) the github context is the caller's: its event,
    ref and workflow_ref. So only the push of a tag to image.yml itself may pass the guard."""

    def setUp(self):
        self.text = IMAGE_YML.read_text()
        self.job = self.text[self.text.index("\n  draft-release:\n"):]
        self.guard = guard_of(self.job)

    def run_of(self, event, ref, workflow):
        return evaluate(self.guard, {"event_name": event, "ref": ref, "repository": "dekajoule/oos",
                                     "workflow_ref": f"dekajoule/oos/.github/workflows/{workflow}@{ref}"})

    def test_the_tag_push_of_image_yml_signs(self):
        self.assertTrue(self.run_of("push", "refs/tags/v0.2.4", "image.yml"))
        self.assertIn("id-token: write", self.job)
        self.assertIn("tags: ['v*']", self.text)

    def test_the_release_statement_is_signed_in_the_release_environment_after_the_image_attestation(self):
        self.assertIn("    environment: release\n", self.job)
        steps = [self.job.index(s) for s in ("id: image-provenance", "secrets.OOS_RELEASE_KEY", "--release-key",
                                             '"$upd" verify', "id: provenance")]
        self.assertEqual(steps, sorted(steps), "image attestation, statement, check, then every file")
        self.assertNotIn("secrets.OOS_RELEASE_KEY", self.text[:self.text.index("\n  draft-release:\n")])
        self.assertNotIn("cp built/boot/out/oos-dev.oosupd", self.job, "the package of the release is the re-packed one")

    def test_nothing_else_signs(self):
        for event, ref, workflow in (
            ("workflow_dispatch", "refs/tags/v0.2.4", "weekly.yml"),  # Weekly by hand on a tag
            ("push", "refs/tags/v0.2.4", "other.yml"),                # a caller started by the push of a tag
            ("push", "refs/heads/main", "image.yml"),                 # a branch push of image.yml
            ("workflow_dispatch", "refs/tags/v0.2.4", "image.yml"),   # image.yml by hand on a tag
            ("schedule", "refs/heads/main", "weekly.yml"),            # the weekly run
        ):
            self.assertFalse(self.run_of(event, ref, workflow), (event, ref, workflow))


if __name__ == "__main__":
    unittest.main()
