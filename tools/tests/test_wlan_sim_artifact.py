# SPDX-License-Identifier: GPL-2.0-or-later
"""Exercise the WLAN launcher with synthetic Cargo output and VM hooks."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parents[1]


class WlanSimArtifactTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "tools/lib").mkdir(parents=True)
        (self.root / "rootfs/out").mkdir(parents=True)
        (self.root / "ui").mkdir()
        (self.root / "bin").mkdir()
        (self.root / "tmp").mkdir()
        shutil.copy(TOOLS / "wlan-sim.sh", self.root / "tools")
        self.executable("rootfs/out/wpa_supplicant", "#!/bin/sh\nexit 0\n")
        self.binary = self.executable("ui/test executable", "#!/bin/sh\nexit 0\n")
        (self.root / "rootfs/deps.sh").write_text("dep_ver() { echo fixture; }\ndep_fetch() { :; }\n")
        (self.root / "tools/lib/sim.sh").write_text("""
sim_busybox() {
    touch "$FIXTURE/staging-started"
}
sim_vm_initramfs() {
    for arg do
        case "$arg" in
            *:/oos-ui-test:ro) cp "${arg%:/oos-ui-test:ro}" "$FIXTURE/staged"; return ;;
        esac
    done
    cp "$1/oos-ui-test" "$FIXTURE/staged"
}
sim_qemu() {
    touch "$FIXTURE/vm-started"
    printf '%s\\n' 'LIVE RADIO TEST PASSED' 'oos-wlan: stick gone' > "$1/log"
}
""")
        self.executable("bin/cargo", """#!/bin/sh
printf '%s\\n' "$@" > "$FIXTURE/cargo-args"
echo 'fixture Cargo diagnostic' >&2
cat "$FIXTURE/messages"
exit "$CARGO_EXIT"
""")

    def executable(self, name, content):
        path = self.root / name
        path.write_text(content)
        path.chmod(0o755)
        return path

    def artifact(self, name="oos-ui", test=True, executable=True):
        return {
            "reason": "compiler-artifact",
            "target": {"name": name},
            "profile": {"test": test},
            "executable": str(self.binary) if executable else None,
        }

    def run_launcher(self, messages, cargo_exit=0):
        (self.root / "messages").write_text("".join(json.dumps(message) + "\n" for message in messages))
        env = dict(os.environ, HOME=str(self.root), TMPDIR=str(self.root / "tmp"),
                   PATH=f"{self.root / 'bin'}:{os.environ['PATH']}",
                   FIXTURE=str(self.root), CARGO_EXIT=str(cargo_exit))
        return subprocess.run(
            ["sh", str(self.root / "tools/wlan-sim.sh")],
            env=env, capture_output=True, text=True, timeout=60, check=False,
        )

    def assert_no_staging_or_vm(self):
        for name in ("staging-started", "staged", "vm-started", "tmp/oos-wlan-sim/oos-ui-test"):
            self.assertFalse((self.root / name).exists(), name)

    def test_artifact_from_failed_build_is_rejected(self):
        result = self.run_launcher([self.artifact()], cargo_exit=101)
        self.assertEqual(result.returncode, 101, result.stderr)
        self.assertIn("fixture Cargo diagnostic", result.stderr)
        self.assert_no_staging_or_vm()

    def test_build_without_matching_artifact_is_rejected(self):
        result = self.run_launcher([self.artifact(name="dependency")])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("found 0", result.stderr)
        self.assert_no_staging_or_vm()

    def test_build_with_multiple_matching_artifacts_is_rejected(self):
        other = self.artifact()
        other["executable"] = str(self.executable("ui/other", "#!/bin/sh\nexit 1\n"))
        result = self.run_launcher([self.artifact(), other])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("found 2", result.stderr)
        self.assert_no_staging_or_vm()

    def test_missing_test_executable_is_rejected(self):
        self.binary.unlink()
        result = self.run_launcher([self.artifact()])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Cargo test executable is missing", result.stderr)
        self.assert_no_staging_or_vm()

    def test_non_executable_test_file_is_rejected(self):
        self.binary.chmod(0o644)
        result = self.run_launcher([self.artifact()])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Cargo test executable is missing or not executable", result.stderr)
        self.assert_no_staging_or_vm()

    def test_single_matching_test_executable_is_staged(self):
        result = self.run_launcher([
            self.artifact(name="dependency"), self.artifact(test=False),
            self.artifact(executable=False), self.artifact(), {"reason": "build-finished", "success": True},
        ])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("fixture Cargo diagnostic", result.stderr)
        args = (self.root / "cargo-args").read_text().splitlines()
        self.assertEqual(args[args.index("--target") + 1], "aarch64-unknown-linux-musl")
        self.assertIn("--no-run", args)
        self.assertEqual(list((self.root / "tmp/oos-wlan-sim").glob("build.*")), [])
        self.assertEqual((self.root / "staged").read_bytes(), self.binary.read_bytes())
        self.assertTrue((self.root / "vm-started").exists())
