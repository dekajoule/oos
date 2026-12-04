# SPDX-License-Identifier: GPL-2.0-or-later

"""Offline tests of report directory selection in device-test.py."""
from contextlib import redirect_stdout
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch


ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("oos_device_test_isolation", ROOT / "tools/device-test.py")
device_test = importlib.util.module_from_spec(spec)
with patch.object(sys, "path", sys.path.copy()):
    spec.loader.exec_module(device_test)


class FixtureLink:
    def __init__(self, identity):
        self.identity = identity

    def send(self, command):
        self.command = command

    def text_reply(self, _timeout):
        return {"*IDN?": self.identity, ":SYST:ERR?": '0,"No error"'}[self.command]


class ReportIsolation(unittest.TestCase):
    stamp = "20261202-120000"

    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.root = Path(workspace.name).resolve()
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(self.root)
        self.clock = SimpleNamespace(
            strftime=lambda fmt: self.stamp if fmt == "%Y%m%d-%H%M%S" else "12:00:00",
            time=lambda: 0.0,
            sleep=Mock(),
        )
        self.spawn = Mock(side_effect=lambda *args, **kwargs: Mock())
        self.addCleanup(device_test.use_profile, "dho")
        for name, value in {
            "time": self.clock,
            "subprocess": SimpleNamespace(Popen=self.spawn, DEVNULL=subprocess.DEVNULL),
            "signal": SimpleNamespace(signal=Mock(), SIGTERM=device_test.signal.SIGTERM),
            "TESTS": [test for test in device_test.TESTS if test[2] is device_test.identity],
        }.items():
            override = patch.object(device_test, name, value)
            override.start()
            self.addCleanup(override.stop)

    def invoke(self, *args, build="fixture", serial="0"):
        stdout = io.StringIO()
        link = FixtureLink(f"OOS,DHO804,{serial},{build}")
        with (
            patch.object(sys, "argv", ["device-test.py", "--tier", "a0", *args]),
            patch.object(device_test, "Link", return_value=link) as connect,
            redirect_stdout(stdout),
        ):
            if "--list" in args:
                device_test.main()
                connect.assert_not_called()
            else:
                with self.assertRaises(SystemExit) as stopped:
                    device_test.main()
                self.assertEqual(stopped.exception.code, 0, stdout.getvalue())
        return stdout.getvalue()

    def assert_evidence(self, directory, build, serial="0"):
        identity = f"OOS,DHO804,{serial},{build}"
        results = json.loads((directory / "results.json").read_text())
        self.assertEqual(results, [
            {"tier": "a0", "test": "identity", "result": "PASS", "s": 0.0, "detail": identity},
        ])
        self.assertIn(f"| PASS | a0 | identity | 0.0 | {identity} |", (directory / "report.md").read_text())
        self.assertIn(f"scope: {identity}", (directory / "run.log").read_text())

    def test_overlapping_simulators_in_the_same_second_keep_their_own_reports(self):
        def while_first_child_starts(seconds):
            self.assertEqual(seconds, 1.5)
            self.clock.sleep.side_effect = None
            self.invoke("--sim", build="second")

        self.clock.sleep.side_effect = while_first_child_starts
        self.invoke("--sim", build="first")

        reports = list(Path("device-test").iterdir())
        self.assertEqual(len(reports), 2)
        by_build = {json.loads((out / "results.json").read_text())[0]["detail"].split(",")[-1]: out for out in reports}
        self.assertEqual(set(by_build), {"first", "second"})
        for build, other in (("first", "second"), ("second", "first")):
            out = by_build[build]
            self.assert_evidence(out, build)
            self.assertNotIn(f"OOS,DHO804,0,{other}", (out / "run.log").read_text())
        self.assertEqual(self.spawn.call_count, 2)

    def test_explicit_output_reuses_the_requested_directory(self):
        out = Path("custom/reports")
        self.invoke("--sim", "--out", str(out), build="first")
        self.invoke("--sim", "--out", str(out), build="second")
        self.assert_evidence(out, "second")
        self.assertIn("scope: OOS,DHO804,0,first", (out / "run.log").read_text())
        self.assertEqual(list(self.root.iterdir()), [self.root / "custom"])

    def test_installed_device_uses_the_timestamp_directory(self):
        self.invoke("--host", "scope.invalid", serial="fixture")
        self.assert_evidence(Path("device-test") / self.stamp, "fixture", serial="fixture")
        self.spawn.assert_not_called()

    def test_save_known_writes_the_default_known_file_beside_reports(self):
        stdout = self.invoke("--sim", "--save-known")
        known = Path("device-test/known.json")
        out = next(p for p in known.parent.iterdir() if p.is_dir())
        self.assertEqual(known.read_bytes(), (out / "results.json").read_bytes())
        self.assertIn(f"known run: {known}", stdout)

    def test_list_skips_report_creation_and_child_launch(self):
        self.assertIn("tests: identity", self.invoke("--sim", "--list"))
        self.assertIn("tests: identity", self.invoke("--sim", "--list", "--out", "custom/reports"))
        self.assertEqual(list(self.root.iterdir()), [])
        self.spawn.assert_not_called()
        self.clock.sleep.assert_not_called()
