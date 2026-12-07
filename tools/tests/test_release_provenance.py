# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""The provenance of a release (ADR 0103): tools/release-verify.py against a stand-in for `gh` that verifies only for
the workflow it was told signed, and answers with a certificate made up here; tools/release-sources.sh sums, which
names the source archives the release workflow attests. No network."""
import hashlib
import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
VERIFY = ROOT / "tools/release-verify.py"
SOURCES = ROOT / "tools/release-sources.sh"
SIGNER = "dekajoule/oos/.github/workflows/image.yml"
GOOD = "https://github.com/dekajoule/oos/.github/workflows/image.yml@refs/tags/v0.2.4"
# `gh attestation verify ... --signer-workflow W ...`: fails unless W is the workflow in $FAKE_GH/signer, as gh does for
# an attestation another workflow signed; else prints $FAKE_GH/cert.json as what it verified. Every call goes to
# $FAKE_GH/calls, one argument per line, an empty line after each call.
FAKE_GH = r'''#!/bin/sh
printf '%s\n' "$@" "" >> "$FAKE_GH/calls"
[ "$1 $2" = "attestation verify" ] || exit 9
want=
while [ $# -gt 0 ]; do
	case $1 in --signer-workflow) want=$2; shift ;; esac
	shift
done
[ "$want" = "$(cat "$FAKE_GH/signer")" ] || { echo 'Error: verifying with issuer "sigstore.dev"' >&2; exit 1; }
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


class ReleaseVerifyTests(unittest.TestCase):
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
        self.attested(SIGNER, [cert()])

    def attested(self, signer, certs):
        """The stand-in's attestation: signed by `signer`, with these certificates."""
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

    def test_the_release_workflow_at_a_tag_passes(self):
        r = self.run_verify(str(self.file))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("OK", r.stdout)
        args = self.calls()[0]
        self.assertEqual(args[:3], ["attestation", "verify", str(self.file)])
        for flag, value in (("--repo", "dekajoule/oos"), ("--signer-workflow", SIGNER),
                            ("--cert-oidc-issuer", "https://token.actions.githubusercontent.com"),
                            ("--format", "json")):
            self.assertEqual(args[args.index(flag) + 1], value)
        self.assertIn("--deny-self-hosted-runners", args)
        self.assertNotIn("--source-ref", args)

    def test_another_signing_workflow_fails_in_gh(self):
        for signer in ("yottabytesolutions/oos/.github/workflows/release.yml",
                       "dekajoule/oos/.github/workflows/ci.yml"):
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
            "another repository": cert(sourceRepositoryURI="https://github.com/someone/oos"),
            "a self-hosted runner": cert(runnerEnvironment="self-hosted"),
            "another issuer": cert(issuer="https://example.invalid"),
            "another ref": cert(sourceRepositoryRef="refs/heads/main"),
        }
        for what, c in wrong.items():
            self.attested(SIGNER, [cert(), c])
            r = self.run_verify(str(self.file))
            self.assertEqual(r.returncode, 1, what)
            self.assertIn("FAIL", r.stdout, what)

    def test_no_attestation_fails(self):
        self.attested(SIGNER, [])
        r = self.run_verify(str(self.file))
        self.assertEqual(r.returncode, 1)
        self.assertIn("no attestation", r.stdout)

    def test_tag_and_bundle_are_passed_and_the_tag_is_held(self):
        r = self.run_verify("--tag", "v0.2.4", "--bundle", "b.sigstore.json", str(self.file))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        args = self.calls()[0]
        self.assertEqual(args[args.index("--source-ref") + 1], "refs/tags/v0.2.4")
        self.assertEqual(args[args.index("--bundle") + 1], "b.sigstore.json")
        r = self.run_verify("--tag", "v0.2.5", str(self.file))
        self.assertEqual(r.returncode, 1)
        self.assertIn("not of v0.2.5", r.stdout)
        r = self.run_verify("--tag", "main", str(self.file))
        self.assertEqual(r.returncode, 2)

    def test_every_file_is_checked_and_one_failure_fails(self):
        other = self.dir / "SHA256SUMS"
        other.write_text("sums\n")
        r = self.run_verify(str(self.file), str(other))
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(len(self.calls()), 2)
        self.attested(SIGNER, [cert("https://github.com/dekajoule/oos/.github/workflows/image.yml@refs/heads/x")])
        r = self.run_verify(str(self.file), str(other))
        self.assertEqual(r.returncode, 1)
        self.assertEqual(r.stdout.count("FAIL"), 2)

    def test_without_gh(self):
        r = self.run_verify(str(self.file), path=str(self.dir / "nothing"))
        self.assertEqual(r.returncode, 2)
        self.assertIn("gh", r.stderr)


class ReleaseSourcesSumsTests(unittest.TestCase):
    def test_sums_name_only_the_listed_files(self):
        listed = subprocess.run([str(SOURCES), "list"], capture_output=True, text=True, check=True).stdout.split()
        plain = [n for n in listed if not any(c in n for c in "*?[|") and n != "SHA256SUMS"]
        mesa = next(n for n in listed if n.startswith("mesa_"))
        mesa_file = mesa.split("|")[1].replace("*", "xz")
        with tempfile.TemporaryDirectory() as work:
            a, b = Path(work, "a"), Path(work, "b")
            a.mkdir()
            b.mkdir()
            files = {a / plain[0]: b"kernel", b / plain[1]: b"one", b / mesa_file: b"mesa"}
            for f, data in files.items():
                f.write_bytes(data)
            (b / "stray-1.0.tar.gz").write_bytes(b"not listed")
            r = subprocess.run([str(SOURCES), "sums", str(a), str(b)], capture_output=True, text=True, check=False)
        self.assertEqual(r.returncode, 0, r.stderr)
        want = sorted(f"{hashlib.sha256(d).hexdigest()}  {f.name}" for f, d in files.items())
        self.assertEqual(sorted(r.stdout.splitlines()), want)
        self.assertIn(f"no file for {plain[2]}", r.stderr)
        self.assertNotIn("stray", r.stdout + r.stderr)


if __name__ == "__main__":
    unittest.main()
