# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""Exercise the simulator wrapper without booting a guest."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
MARKER = "simulation passed\n"


class SimQemu(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.work = Path(temporary.name) / "simulation files"
        self.work.mkdir()
        self.scratch = Path(temporary.name) / "scratch"
        self.scratch.mkdir()
        self.log = self.work / "log"
        emulator = Path(temporary.name) / "qemu-system-aarch64"
        emulator.write_text("#!/bin/sh\n"
                            "IFS= read -r line && [ \"$line\" = 'guest input' ] || exit 99\n"
                            "printf '%s\\n' 'simulation passed'\n"
                            "exit \"$QEMU_STATUS\"\n")
        emulator.chmod(0o755)
        self.env = dict(os.environ, PATH=f"{temporary.name}:{os.environ['PATH']}", TMPDIR=str(self.scratch))

    def run_sim(self, status):
        result = subprocess.run(
            ["sh", "-eu", "-c", 'root=$1; . "$root/tools/lib/sim.sh"; sim_qemu "$2" 512',
             "sh", str(ROOT), str(self.work)],
            env=dict(self.env, QEMU_STATUS=str(status)), text=True, input="guest input\n",
            capture_output=True, timeout=60,
        )
        self.assertEqual(list(self.scratch.iterdir()), [])
        return result

    def test_emulator_failure_preserves_status_and_output(self):
        result = self.run_sim(7)
        self.assertEqual(result.returncode, 7, result.stderr)
        self.assertEqual(result.stdout, MARKER)
        self.assertEqual(self.log.read_text(), MARKER)

    def test_success_preserves_console_and_log(self):
        result = self.run_sim(0)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, MARKER)
        self.assertEqual(self.log.read_text(), MARKER)

    def test_log_capture_failure_fails_the_wrapper(self):
        self.log.mkdir()
        result = self.run_sim(0)
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, MARKER)
