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
    """A simulator's SCPI link that answers *IDN? with IDENTITY, and keeps what it was sent. With IDENTITY an exception,
    *IDN? raises it (Ctrl-C, or no answer, while the run waits for it); with a function, the answer is what it
    returns."""

    def __init__(self, identity):
        self.identity = identity
        self.sent = []
        self.closed = False

    def send(self, command):
        self.command = command
        self.sent.append(command)

    def text_reply(self, _timeout):
        if isinstance(self.identity, BaseException) and self.command == "*IDN?":
            raise self.identity
        if callable(self.identity) and self.command == "*IDN?":
            return self.identity()
        return {"*IDN?": self.identity, ":SYST:ERR?": '0,"No error"'}[self.command]

    def close(self):
        self.closed = True


def identification(model, firmware, *sockets):
    """The identification page of an oos-ui (`/lxi/identification`) with its model, firmware and SCPI sockets."""
    addrs = "".join(f"<InstrumentAddressString>TCPIP::{p}::SOCKET</InstrumentAddressString>" for p in sockets)
    head = f"<Manufacturer>OOS</Manufacturer><Model>{model}</Model><FirmwareRevision>{firmware}</FirmwareRevision>"
    return f"<LXIDevice>{head}{addrs}</LXIDevice>".encode()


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
        self.started = []
        self.links = {}
        # the build of the run in progress: what the script asks the oos-ui binary, and what its simulator answers
        self.build = None
        self.web = lambda scope: (200, identification("DHO804", self.build, scope.port))
        self.addCleanup(device_test.use_profile, "dho")
        for name, value in {
            "time": self.clock,
            "subprocess": SimpleNamespace(
                Popen=self.spawn,
                run=self.script,
                DEVNULL=subprocess.DEVNULL,
                SubprocessError=subprocess.SubprocessError,
                TimeoutExpired=subprocess.TimeoutExpired,
            ),
            "signal": SimpleNamespace(signal=Mock(), SIGTERM=device_test.signal.SIGTERM,
                                      SIGINT=device_test.signal.SIGINT),
            "TESTS": [test for test in device_test.TESTS if test[2] is device_test.identity],
        }.items():
            override = patch.object(device_test, name, value)
            override.start()
            self.addCleanup(override.stop)
        web = patch.object(device_test.Scope, "http", lambda scope, path, **_kw: self.web(scope))
        web.start()
        self.addCleanup(web.stop)

    def script(self, argv, **_kwargs):
        """A stand-in for oos-ui --script: the `scpi` line of the script answered with the run's build."""
        line = Path(argv[argv.index("--script") + 1]).read_text().split()
        self.assertEqual(line[2:], ["*IDN?"])
        Path(line[1]).write_text(f"> *IDN?\nOOS,DHO804,0,{self.build}\n")

    def child(self, argv, **_kwargs):
        """A stand-in for oos-ui --serve: it holds the ports it was given, as the real one listens on them, so a port
        handed to it is not free for a run that starts later."""
        for flag in ("--scpi-port", "--web-port"):
            held = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            self.addCleanup(held.close)
            held.bind(("", int(argv[argv.index(flag) + 1])))
        self.started.append(Mock())
        return self.started[-1]

    def ports(self, call):
        argv = call.args[0]
        return int(argv[argv.index("--scpi-port") + 1]), int(argv[argv.index("--web-port") + 1])

    def invoke(self, *args, build="fixture", serial="0", answers=None, code=0):
        """A run of device-test.py for BUILD; ANSWERS: the *IDN? of each simulator it reaches in turn (default: its own,
        BUILD's)."""
        stdout = io.StringIO()
        answers = answers or [f"OOS,DHO804,{serial},{build}"]
        self.fixtures = links = [FixtureLink(a) for a in answers]
        outer, self.build = self.build, build
        try:
            with (
                patch.object(sys, "argv", ["device-test.py", "--tier", "a0", *args]),
                patch.object(device_test, "Link", side_effect=links) as connect,
                redirect_stdout(stdout),
            ):
                if "--list" in args:
                    device_test.main()
                    connect.assert_not_called()
                else:
                    with self.assertRaises(SystemExit) as stopped:
                        device_test.main()
                    self.assertEqual(stopped.exception.code, code, stdout.getvalue())
        finally:
            self.build = outer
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

    def assert_foreign(self, stdout, message, before=()):
        """The run failed on the simulator check alone, naming MESSAGE, after the INFO rows BEFORE (the attempts it
        gave up); every oos-ui it started is stopped, and the foreign simulator got nothing but *IDN?."""
        out = next(Path("device-test").iterdir())
        results = json.loads((out / "results.json").read_text())
        rows = [(r["test"], r["result"]) for r in results]
        self.assertEqual(rows, [("simulator_is_this_build", r) for r in ["INFO"] * len(before) + ["FAIL"]])
        for row, detail in zip(results, [*before, message]):
            self.assertIn(detail, row["detail"])
        self.assertIn(f"FAIL: not the simulator this run started, another program holds a port: {message}", stdout)
        self.assertIn("| FAIL | start | simulator_is_this_build |", (out / "report.md").read_text())
        for proc in self.started:
            proc.terminate.assert_called()
        for link in self.fixtures:
            self.assertEqual(link.sent, ["*IDN?"])
            self.assertTrue(link.closed)

    def test_a_foreign_answer_on_the_named_scpi_port_fails_the_run(self):
        scpi, web = device_test.free_ports(2)
        stdout = self.invoke("--sim", "--scpi-port", str(scpi), "--web-port", str(web), build="mine",
                             answers=["OOS,DHO804,0,oos-ui 0.1.0"], code=1)
        self.assert_foreign(stdout, f"SCPI port {scpi} answers *IDN? with 'OOS,DHO804,0,oos-ui 0.1.0', "
                                    "this build with 'OOS,DHO804,0,mine'")
        # ports named on the command line: no second start, nothing but *IDN? sent to the foreign simulator
        self.assertEqual(self.spawn.call_count, 1)
        self.assertEqual(self.links["mine"], [("127.0.0.1", scpi)])

    def test_a_web_port_held_by_another_simulator_fails_the_run(self):
        """The same build behind both ports, but the web port names another SCPI socket: a second oos-ui, which
        another run started, holds it."""
        scpi, web = device_test.free_ports(2)
        self.web = lambda scope: (200, identification("DHO804", "mine", 1234))
        stdout = self.invoke("--sim", "--scpi-port", str(scpi), "--web-port", str(web), build="mine", code=1)
        self.assert_foreign(stdout, f"web port {web} names HTTP 200, OOS,DHO804,mine with SCPI socket 1234, "
                                    f"this build OOS,DHO804,mine with {scpi}")

    def test_a_web_port_of_another_version_fails_the_run(self):
        scpi, web = device_test.free_ports(2)
        self.web = lambda scope: (200, identification("DHO804", "oos-ui 0.1.0", scope.port))
        stdout = self.invoke("--sim", "--scpi-port", str(scpi), "--web-port", str(web), build="oos-ui 0.2.4", code=1)
        self.assert_foreign(stdout, f"web port {web} names HTTP 200, OOS,DHO804,oos-ui 0.1.0 with SCPI socket {scpi}, "
                                    f"this build OOS,DHO804,oos-ui 0.2.4 with {scpi}")

    def test_a_simulator_that_lost_its_scpi_port_fails_the_run(self):
        """The oos-ui of this run did not get its SCPI port: its identification names no SCPI socket."""
        scpi, web = device_test.free_ports(2)
        self.web = lambda scope: (200, identification("DHO804", "mine"))
        stdout = self.invoke("--sim", "--scpi-port", str(scpi), "--web-port", str(web), build="mine", code=1)
        self.assert_foreign(stdout, f"web port {web} names HTTP 200, OOS,DHO804,mine with SCPI socket none")

    def test_a_silent_scpi_holder_fails_the_run(self):
        """A holder of the named SCPI port that takes the connection and never answers: FAIL with a row, not GONE."""
        scpi, web = device_test.free_ports(2)
        silent = device_test.LinkError("SCPI read: timed out")
        stdout = self.invoke("--sim", "--scpi-port", str(scpi), "--web-port", str(web), build="mine",
                             answers=[silent], code=1)
        self.assert_foreign(stdout, f"SCPI port {scpi} gives no answer to *IDN? (SCPI read: timed out)")
        self.assertNotIn("GONE:", stdout)

    def test_a_silent_holder_of_chosen_ports_is_left_for_other_ports(self):
        stdout = self.invoke("--sim", build="mine", answers=[device_test.LinkError("SCPI read: timed out"),
                                                             "OOS,DHO804,0,mine"])
        first, second = (self.ports(call) for call in self.spawn.call_args_list)
        self.assertIn(f"INFO  SCPI port {first[0]} gives no answer to *IDN? (SCPI read: timed out): oos-ui again, on "
                      f"SCPI port {second[0]} and web port {second[1]}", stdout)
        results = json.loads((next(Path("device-test").iterdir()) / "results.json").read_text())
        self.assertEqual([(r["test"], r["result"]) for r in results],
                         [("simulator_is_this_build", "INFO"), ("identity", "PASS")])

    def test_chosen_ports_held_by_another_program_are_chosen_again_once(self):
        """The run passes on the second simulator, and its report keeps the first one's port and answer."""
        stdout = self.invoke("--sim", build="mine", answers=["OOS,DHO804,0,theirs", "OOS,DHO804,0,mine"])
        self.assertEqual(self.spawn.call_count, 2)
        first, second = (self.ports(call) for call in self.spawn.call_args_list)
        self.assertEqual(self.links["mine"], [("127.0.0.1", first[0]), ("127.0.0.1", second[0])])
        evidence = (f"SCPI port {first[0]} answers *IDN? with 'OOS,DHO804,0,theirs', this build with "
                    f"'OOS,DHO804,0,mine': oos-ui again, on SCPI port {second[0]} and web port {second[1]}")
        self.assertIn(f"INFO  {evidence}", stdout)
        self.started[0].terminate.assert_called()
        self.assertEqual(self.fixtures[0].sent, ["*IDN?"])
        self.assertTrue(self.fixtures[0].closed)
        out = next(Path("device-test").iterdir())
        results = json.loads((out / "results.json").read_text())
        self.assertEqual(results[0], {"tier": "start", "test": "simulator_is_this_build", "result": "INFO", "s": 0,
                                      "detail": evidence})
        self.assertEqual([r["test"] for r in results[1:]], ["identity"])
        self.assertIn(f"| INFO | start | simulator_is_this_build | 0 | {evidence} |", (out / "report.md").read_text())

    def test_chosen_ports_held_twice_fail_the_run(self):
        stdout = self.invoke("--sim", build="mine", answers=["OOS,DHO804,0,theirs"] * 2, code=1)
        first, second = (self.ports(call) for call in self.spawn.call_args_list)
        self.assert_foreign(stdout, f"SCPI port {second[0]} answers *IDN? with 'OOS,DHO804,0,theirs'",
                            before=[f"SCPI port {first[0]} answers *IDN? with 'OOS,DHO804,0,theirs'"])
        self.assertEqual(self.spawn.call_count, 2)

    def assert_nothing_sent_after_interrupt(self, stdout):
        """Ctrl-C (or SIGTERM) before the simulator was known to be the run's own: no set-up sent, link closed,
        oos-ui stopped."""
        self.assertIn("stopped before the simulator was known to be this run's: nothing sent to it", stdout)
        self.assertNotIn("back to the waveform view", stdout)
        self.assertEqual(self.fixtures[0].sent, ["*IDN?"])
        self.assertTrue(self.fixtures[0].closed)
        self.started[0].terminate.assert_called()

    def test_ctrl_c_while_asking_the_identity_sends_nothing_more(self):
        stdout = self.invoke("--sim", build="mine", answers=[KeyboardInterrupt()], code=130)
        self.assert_nothing_sent_after_interrupt(stdout)

    def test_ctrl_c_while_reading_the_web_identification_sends_nothing_more(self):
        def interrupted(_scope):
            raise KeyboardInterrupt

        self.web = interrupted
        stdout = self.invoke("--sim", build="mine", code=130)
        self.assert_nothing_sent_after_interrupt(stdout)

    def test_sigterm_ends_the_run_with_143(self):
        """SIGTERM goes through the handler the run installs: the same stop as Ctrl-C, with the shell's code for it."""
        def terminated():
            handler = device_test.signal.signal.call_args.args[1]
            handler(device_test.signal.SIGTERM, None)

        stdout = self.invoke("--sim", build="mine", answers=[terminated], code=143)
        self.assert_nothing_sent_after_interrupt(stdout)

    def test_an_interrupted_run_exits_with_130_and_keeps_no_known_run(self):
        """Ctrl-C during the tests on the run's own simulator: its set-up goes back, the exit code is 130, and the
        partial results do not become the known run."""
        with patch.object(device_test, "TESTS", [("a0", "identity", Mock(side_effect=KeyboardInterrupt), ())]):
            stdout = self.invoke("--sim", "--save-known", build="mine", code=130)
        self.assertIn("stopped: back to the waveform view", stdout)
        self.assertFalse(Path("device-test/known.json").exists())

    def test_ctrl_c_while_a_simulator_starts_stops_it(self):
        """Ctrl-C in the wait for the listeners, of the first start and of the start on other ports: the oos-ui
        just started is stopped as well."""
        for wait, answers in ((1, ["OOS,DHO804,0,mine"]), (2, ["OOS,DHO804,0,theirs"])):
            with self.subTest(wait=wait):
                self.started.clear()
                waits = iter(range(1, 3))

                def sleep(_seconds, wait=wait, waits=waits):
                    if next(waits) == wait:
                        raise KeyboardInterrupt

                self.clock.sleep.side_effect = sleep
                self.invoke("--sim", build="mine", answers=answers, code=130)
                self.assertEqual(len(self.started), wait)
                for proc in self.started:
                    proc.terminate.assert_called()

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
