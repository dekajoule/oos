# Copyright (C) 2026 OOS contributors
# SPDX-License-Identifier: GPL-2.0-or-later

"""Offline tests of report directory selection in device-test.py."""
from contextlib import redirect_stdout
import importlib.util
import io
import json
import os
import socket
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
        self.spawn = Mock(side_effect=self.child)
        self.links = {}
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

    def child(self, argv, **_kwargs):
        """A stand-in for oos-ui --serve: it holds the ports it was given, as the real one listens on them, so a port
        handed to it is not free for a run that starts later."""
        for flag in ("--scpi-port", "--web-port"):
            held = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            self.addCleanup(held.close)
            held.bind(("", int(argv[argv.index(flag) + 1])))
        return Mock()

    def ports(self, call):
        argv = call.args[0]
        return int(argv[argv.index("--scpi-port") + 1]), int(argv[argv.index("--web-port") + 1])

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
        self.links[build] = [call.args[:2] for call in connect.call_args_list]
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
        first, second = (self.ports(call) for call in self.spawn.call_args_list)
        self.assertEqual(len({*first, *second}), 4, (first, second))
        self.assertEqual(self.links["first"], [("127.0.0.1", first[0])])
        self.assertEqual(self.links["second"], [("127.0.0.1", second[0])])

    def test_simulator_keeps_ports_named_on_the_command_line(self):
        scpi, web = device_test.free_ports(2)
        self.invoke("--sim", "--scpi-port", str(scpi), "--web-port", str(web), build="named")
        self.assertEqual(self.ports(self.spawn.call_args), (scpi, web))
        self.assertEqual(self.links["named"], [("127.0.0.1", scpi)])

    def test_simulator_picks_the_other_port_apart_from_the_named_one(self):
        named, other = device_test.free_ports(2)
        offered = iter([named, other])

        class System:
            """The system's choice for port 0: first the port named on the command line, which is free until oos-ui
            starts, then another."""

            def __init__(self, *_args):
                self.port = None

            def bind(self, _address):
                self.port = next(offered)

            def getsockname(self):
                return ("0.0.0.0", self.port)

            def close(self):
                pass

        system = SimpleNamespace(socket=System, AF_INET=socket.AF_INET, SOCK_STREAM=socket.SOCK_STREAM)
        with patch.object(device_test, "socket", system):
            self.invoke("--sim", "--scpi-port", str(named), build="one-named")
        self.assertEqual(self.ports(self.spawn.call_args), (named, other))
        self.assertEqual(self.links["one-named"], [("127.0.0.1", named)])

    def test_free_ports_are_different_and_free(self):
        ports = device_test.free_ports(3)
        self.assertEqual(len(set(ports)), 3)
        for port in ports:
            with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as k:
                k.bind(("", port))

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
        self.assertEqual(self.links["fixture"], [("scope.invalid", 5555)])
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
