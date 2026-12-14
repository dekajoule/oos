# Copyright (C) 2026 OOS contributors
# SPDX-License-Identifier: GPL-2.0-or-later
"""Docker build checks and native-only simulation entry points, without Docker."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class DockerChecks(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.bin = Path(tmp.name)
        self.env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}")
        self.fake("docker", """case "$*" in
    'buildx version') [ "$BUILDX" = yes ];;
    'image inspect --format {{.Os}}/{{.Architecture}} '*) echo "$PLATFORM";;
    'image inspect '*) [ "$CACHED" = yes ];;
    'buildx build --load --platform linux/arm64 -t '*) cat >/dev/null; echo built >&2;;
    *) exit 99;;
esac
""")

    def fake(self, name, body):
        path = self.bin / name
        path.write_text("#!/bin/sh\n" + body)
        path.chmod(0o755)

    def image(self, buildx="yes", platform="linux/arm64", cached="yes"):
        return subprocess.run(
            ["/bin/sh", "-ec", '. tools/lib/portable.sh; . tools/lib/docker.sh; oos_image test linux/arm64'],
            cwd=ROOT, input="FROM @ALPINE@\n", text=True, capture_output=True,
            env=dict(self.env, BUILDX=buildx, PLATFORM=platform, CACHED=cached),
        )

    def test_missing_buildx(self):
        result = self.image(buildx="no")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Install or enable the Docker Buildx plugin", result.stderr)

    def test_wrong_platform(self):
        for cached in ("yes", "no"):
            with self.subTest(cached=cached):
                result = self.image(platform="linux/amd64", cached=cached)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("expected linux/arm64", result.stderr)
                self.assertIn("docker image rm", result.stderr)

    def test_correct_platform(self):
        for cached in ("yes", "no"):
            with self.subTest(cached=cached):
                result = self.image(cached=cached)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertRegex(result.stdout, r"^test:[0-9a-f]{12}\n$")
                self.assertEqual("built" in result.stderr, cached == "no")

    def test_native_arm64_host_names(self):
        for arch in ("aarch64", "arm64"):
            with self.subTest(arch=arch):
                self.fake("uname", f"echo {arch}\n")
                result = subprocess.run(
                    ["/bin/sh", "-ec", ". tools/lib/portable.sh; . tools/lib/docker.sh; native_arm64_test test"],
                    cwd=ROOT, env=self.env, text=True, capture_output=True,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, "")

    def test_native_only_simulations_skip_on_x86(self):
        self.fake("uname", "echo x86_64\n")
        # Abort before any workspace changes or Docker calls if the skip is missing.
        self.fake("rm", "exit 99\n")
        self.fake("mkdir", "exit 99\n")
        for script in ("tools/fw-sim.sh", "tools/ssh-sim.sh", "gpu/test-host.sh"):
            with self.subTest(script=script):
                result = subprocess.run(
                    ["/bin/sh", script], cwd=ROOT, env=self.env, text=True, capture_output=True,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("needs an arm64 host", result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
