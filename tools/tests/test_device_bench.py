# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""device-bench.py without a scope: the timing and trigger checks, output, and comparisons against a baseline."""
from contextlib import redirect_stderr, redirect_stdout
import copy
import importlib.util
from io import StringIO
import json
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("device_bench", ROOT / "tools/device-bench.py")
bench = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bench)

STATE = ("fps 29.9 frames 1623 records 270 run Run status Auto t 56.4 step 2.2 ms (acq 0.8 draw 0.8) render 4.8 ms "
         "present 0.0 ms pipeline Batch interp Exact acquired 289 used 281 dropped 7 measured 0 compress k 1")



def pipeline_answers(n):
    """The answers of `:SYST:PIP:COUN?`, `STAG?` and `PICT?` at the `n`th reading, as public OOS formats them: 500
    frames acquired between two readings, 100 reads of 5 frames and 4 MB."""
    count = f"{1000 + 500 * n},{980 + 500 * n},10,0,0,10,0,0,0,10,0"
    stages = (f"STEP,{30 * n},4.000E-3,8.000E-3,2.000E-3,4.000E-3;REND,{30 * n},9.9E37,9.9E37,9.9E37,9.9E37;"
              f"READ,{100 * n},1.000E-3,2.000E-3,5.000E-4,1.000E-3;PAYL,{100 * n},{500 * n},{4_000_000 * n}")
    pictures = (f"{30 * n},2,0,0,0,{30 * n},1.600E-2,3.200E-2,{30 * n},{480 * n},{7680 * n},12,16,20,0,"
                f"{28 * n},{448 * n},{7168 * n}")
    return {":SYST:PIP:COUN?": count, ":SYST:PIP:STAG?": stages, ":SYST:PIP:PICT?": pictures}


class Clock:
    def __init__(self):
        self.now = 0.0

    def sleep(self, seconds):
        self.now += seconds

    def read(self):
        return self.now


# the setup after `*RST` as the fake answers it: the queries of `setup_items`, the generator's output, the run state
DEFAULTS = {":CHAN1:VERN?": "0", ":TIM:VERN?": "0", ":TIM:SCAL?": "1e-06", ":TIM:OFFS?": "0", ":TIM:DEL:ENAB?": "0",
            ":TIM:DEL:SCAL?": "1e-07", ":TIM:DEL:OFFS?": "0", ":TIM:MODE?": "MAIN", ":ACQ:TYPE?": "NORM",
            ":ACQ:AVER?": "2", ":TRIG:MODE?": "EDGE", ":TRIG:EDGE:SOUR?": "CHAN1", ":TRIG:EDGE:LEV?": "0",
            ":TRIG:EDGE:SLOP?": "POS", ":TRIG:SWE?": "AUTO", ":DISP:GRAD:TIME?": "MIN", ":SYST:GET? mdepth": "0",
            ":SYST:GET? meas": "", ":SYST:GET? meas2": "", ":SYST:GET? cat": "", ":SOUR:FUNC?": "SIN",
            ":SOUR:FREQ?": "1000", ":SOUR:VOLT?": "1", ":SOUR:VOLT:OFFS?": "0", ":SOUR:OUTP?": "0",
            ":TRIG:STAT?": "AUTO", ":TIM:HREF:MODE?": "CENT", ":TIM:ROLL?": "1", ":TRIG:COUP?": "DC",
            ":TRIG:HOLD?": "0", ":TRIG:NREJ?": "0", ":CHAN1:EXP?": "CENT", ":TIM:XY:Z?": "NONE", ":ACQ:COR?": "MATC",
            ":DISP:TYPE?": "DOTS", ":DISP:WBR?": "60", ":DISP:GRID?": "FULL", ":DISP:GBR?": "100", ":DISP:RUL?": "1",
            ":DISP:COL?": "0", ":SOUR:FUNC:SQU:DUTY?": "50", ":SOUR:FUNC:RAMP:SYMM?": "50", ":SOUR:MOD:AM:DEPT?": "100",
            ":SOUR:MOD:FM:DEV?": "100", ":SOUR:MOD:PM:DEV?": "90", ":SOUR:MOD:AM:INT:FREQ?": "100",
            ":SOUR:MOD:AM:INT:FUNC?": "SIN", ":SOUR:MOD:TYP?": "NONE", ":SOUR:MOD?": "0"}
for _c in range(1, 5):
    DEFAULTS.update({f":CHAN{_c}:DISP?": "1" if _c == 1 else "0", f":CHAN{_c}:PROB?": "1", f":CHAN{_c}:COUP?": "DC",
                     f":CHAN{_c}:BWL?": "OFF", f":CHAN{_c}:INV?": "0", f":CHAN{_c}:SCAL?": "1",
                     f":CHAN{_c}:OFFS?": "0", f":CHAN{_c}:UNIT?": "VOLT", f":CHAN{_c}:BIAS?": "0"})
# a user's setup before the run: a value of each kind differs from DEFAULTS, the generator's output off
USER = dict(DEFAULTS, **{
    ":CHAN1:VERN?": "1", ":CHAN1:PROB?": "10", ":CHAN1:COUP?": "AC", ":CHAN1:BWL?": "20M", ":CHAN1:SCAL?": "0.5",
    ":CHAN1:OFFS?": "0.2", ":CHAN2:DISP?": "1", ":CHAN2:SCAL?": "2", ":CHAN4:OFFS?": "-1.5", ":TIM:VERN?": "1",
    ":TIM:SCAL?": "0.001",
    ":TIM:OFFS?": "0.0001", ":TIM:DEL:ENAB?": "1", ":TIM:DEL:SCAL?": "1e-05", ":TIM:DEL:OFFS?": "2e-05",
    ":TIM:MODE?": "XY", ":ACQ:TYPE?": "AVER", ":ACQ:AVER?": "16", ":TRIG:MODE?": "PULS", ":TRIG:EDGE:SOUR?": "CHAN2",
    ":TRIG:EDGE:LEV?": "0.3", ":TRIG:EDGE:SLOP?": "NEG", ":TRIG:SWE?": "NORM", ":DISP:GRAD:TIME?": "INF",
    ":SYST:GET? mdepth": "3", ":SYST:GET? meas": "Pk2Pk:CH1", ":SYST:GET? meas2": "0:CH1:CH2",
    ":SYST:GET? cat": "", ":SOUR:FUNC?": "RAMP", ":SOUR:FREQ?": "2500", ":SOUR:VOLT?": "0.8",
    ":SOUR:VOLT:OFFS?": "0.1", ":TRIG:STAT?": "STOP", ":CHAN3:INV?": "1", ":TIM:HREF:MODE?": "TRIG",
    ":TIM:ROLL?": "0", ":TRIG:COUP?": "LFR", ":TRIG:HOLD?": "1e-06", ":TRIG:NREJ?": "1", ":CHAN1:EXP?": "GND",
    ":TIM:XY:Z?": "CHAN3", ":ACQ:COR?": "RAW", ":DISP:TYPE?": "VECT", ":DISP:WBR?": "80", ":DISP:GRID?": "HALF",
    ":DISP:GBR?": "50", ":DISP:RUL?": "0", ":DISP:COL?": "1", ":CHAN1:UNIT?": "AMP", ":CHAN2:BIAS?": "0.01",
    ":SOUR:FUNC:SQU:DUTY?": "30", ":SOUR:FUNC:RAMP:SYMM?": "20", ":SOUR:MOD:AM:DEPT?": "80", ":SOUR:MOD:FM:DEV?": "50",
    ":SOUR:MOD:PM:DEV?": "45", ":SOUR:MOD:AM:INT:FREQ?": "10", ":SOUR:MOD:AM:INT:FUNC?": "TRI", ":SOUR:MOD:TYP?": "FM",
    ":SOUR:MOD?": "1"})
ON_OFF = {"ON": "1", "OFF": "0"}
# in `states`: the answer is sent, but Ctrl-C stops the query before it is read, so it stays on the connection
LATE = object()


class BenchLink:
    """A scope as the bench sees it over SCPI, with its settings as state: a setter changes the value its query
    answers, `*RST` puts DEFAULTS back, a refused command leaves its error in the queue; a header in `absent` (a
    channel or generator the model lacks) is refused with its error, query or not, and a refused query, as in OOS,
    also answers with the error's text.
    The counters of the OOS state line come from `states`; `sweeps` answer `:TRIG:SWE?` between the first `*RST` and
    the restore's `:SOUR:OUTP OFF`, the part the bench measures. `connect` is the bench's `Link`: a new connection
    to the same scope (its settings, error queue and log of commands), with replies of its own; with `connections`
    set it fails once that many were made. A connection is `dead` once closed or once `drop` was sent on it (the
    first time), as a socket after a lost link or a reply timeout: every call on it fails. A command in `interrupt`
    (once) brings a Ctrl-C (SIGINT) before the scope takes it."""

    def __init__(self, states, sweeps=(), errors=None, setup=None, refuse=(), absent=(), drop=None, interrupt=(),
                 connections=None, pipelines=None):
        self.states = iter(states)
        self.sweeps = iter(sweeps)
        self.errors = errors or {}
        self.state = dict(USER if setup is None else setup)
        self.initial = dict(self.state)
        self.refuse, self.absent = set(refuse), set(absent)
        self.setters = [(setter.split("{}")[0], query) for query, setter in bench.setup_items()]
        self.interrupt, self.drops, self.connections, self.connected = set(interrupt), [drop], connections, 0
        # where each connection's commands start in `commands`
        self.starts = []
        self.commands, self.out, self.queue = [], [], []
        self.measuring = self.dead = False
        # the answers of the pipeline queries, one dict a reading (`pipeline_answers` by default); a missing key is a
        # query the scope does not know
        self.pipelines, self.readings = pipelines, 0

    def connect(self, *args, **kwargs):
        if self.connections is not None and self.connected >= self.connections:
            raise bench.LinkError("no SCPI on scope:5555: [Errno 61] Connection refused")
        self.connected += 1
        self.starts.append(len(self.commands))
        connection = copy.copy(self)
        connection.out, connection.dead = [], False
        return connection

    def close(self):
        self.dead = True

    def send(self, command):
        self.commands.append(command)
        if self.dead:
            raise bench.LinkError("connection closed")
        if command in self.drops:
            self.drops.remove(command)
            self.dead = True
            raise bench.LinkError("connection closed")
        if command in self.interrupt:
            self.interrupt.discard(command)
            signal.raise_signal(signal.SIGINT)
        if command in self.errors:
            raise self.errors[command]
        if command.startswith(tuple(self.absent)):
            self.queue.append('-241,"Hardware missing"')
            if command.endswith("?") or command.startswith(":SYST:GET?"):
                self.out.append('-241,"Hardware missing"')
        elif command.endswith("?") or command.startswith(":SYST:GET?"):
            answer = self.answer(command)
            if answer is not None:
                self.out.append(answer)
        elif command in self.refuse:
            self.queue.append('-224,"Illegal parameter value"')
        else:
            self.apply(command)

    def apply(self, command):
        if command == "*RST":
            self.state.update({q: v for q, v in DEFAULTS.items() if not q.startswith(tuple(self.absent))})
            self.measuring = True
        elif command == "*CLS":
            self.queue.clear()
        elif command in (":RUN", ":STOP", ":SING"):
            self.state[":TRIG:STAT?"] = {":RUN": "AUTO", ":STOP": "STOP", ":SING": "WAIT"}[command]
        elif command.startswith(":SOUR:OUTP "):
            self.measuring = self.measuring and command != ":SOUR:OUTP OFF"
            self.state[":SOUR:OUTP?"] = ON_OFF[command.split()[1]]
        elif command.startswith(":ACQ:MDEP "):
            self.state[":SYST:GET? mdepth"] = {"AUTO": "0", "1k": "1", "10k": "2"}[command.split()[1]]
        elif command.startswith(":MEAS:ITEM "):
            item, source = command.split()[1].split(",")
            self.state[":SYST:GET? meas"] = (self.state[":SYST:GET? meas"] + f" {item}:{source}").strip()
        else:
            for prefix, query in self.setters:
                if command.startswith(prefix):
                    value = command[len(prefix):]
                    # the switches answer 1 or 0, whichever word set them
                    switch = query.endswith((":DISP?", ":ENAB?", ":VERN?"))
                    self.state[query] = ON_OFF.get(value, value) if switch else value
                    return
            # a command that changes a setting `setup_items` does not name: the restore would miss it
            raise AssertionError(f"the bench changes what it does not restore: {command!r}")

    def answer(self, command):
        if command == ":SYST:ERR?":
            return self.queue.pop(0) if self.queue else '0,"No error"'
        if command == ":TRIG:SWE?" and self.measuring:
            return next(self.sweeps, self.state[command])
        if command == ":SYST:STAT?":
            counts = next(self.states)
            if isinstance(counts, BaseException):
                raise counts
            if counts is LATE:
                self.out.append(STATE)
                raise KeyboardInterrupt
            counters = "" if counts is None else f"acquired {counts[0]}"
            if counts is not None and counts[1] is not None:
                counters += f" used {counts[1]} dropped 0"
            return STATE.replace("acquired 289 used 281 dropped 7", counters)
        if command.startswith(":SYST:PIP:"):
            if command == bench.PIPELINE[0][0]:
                self.readings += 1
            answers = (self.pipelines[self.readings - 1] if self.pipelines is not None
                       else pipeline_answers(self.readings - 1))
            if command not in answers:
                self.queue.append('-113,"Undefined header"')
                return '-113,"Undefined header"'
            return answers[command]
        if command in self.state:
            return self.state[command]
        return {"*IDN?": "OOS,DHO804,,test", "*OPC?": "1", ":ACQ:SRAT?": "1250000000", ":ACQ:MDEP?": "1000"}[command]

    def reply(self, timeout=None, what="a command"):
        if self.dead:
            raise bench.LinkError("connection closed")
        if not self.out:
            raise bench.LinkError(f"no reply to {what} in 30 s")
        return self.out.pop(0).encode()

    def query(self, command):
        self.send(command)
        return self.reply(what=repr(command)).decode().strip()


class FixedLink:
    """A scope that answers each query with fixed text and has no errors: for one pipeline reading."""

    def __init__(self, answers):
        self.answers, self.out = answers, []

    def send(self, command):
        self.out.append('0,"No error"' if command == ":SYST:ERR?" else self.answers[command])

    def reply(self, what=None):
        return self.out.pop(0).encode()


def restore_part(commands):
    """The commands of the restore: from the generator's output off (the restore's first step) to the end."""
    return commands[len(commands) - 1 - commands[::-1].index(":SOUR:OUTP OFF"):]


def settings(commands):
    """The commands that set something, without the queries."""
    return [c for c in commands if not c.endswith("?") and not c.startswith(":SYST:GET?")]


def run_part(commands):
    """The commands of the measured views: from the first `*RST` to the restore."""
    return commands[commands.index("*RST"):len(commands) - len(restore_part(commands))]


def run(label, **views):
    """A result as `bench` writes it: per view the medians given (low = high = median)."""
    return {"label": label, "views": {v: {"summary": {k: {"median": x, "low": x, "high": x} for k, x in f.items()}}
                                     for v, f in views.items()}}


class Bench(unittest.TestCase):
    def fixture(self, states, *options, sweeps=(), runs=1, link=None, views="1ch-1us"):
        clock = Clock()
        if link is None:
            link = BenchLink(states, sweeps)
        self.link = link
        stdout, stderr = StringIO(), StringIO()
        with tempfile.TemporaryDirectory() as d:
            path = Path(d, "run.json")
            with patch.object(bench, "Link", side_effect=link.connect), patch.multiple(
                bench.time, sleep=clock.sleep, monotonic=clock.read, time=clock.read, perf_counter=clock.read,
            ), redirect_stdout(stdout), redirect_stderr(stderr):
                try:
                    status = bench.main(["--host", "scope", "--views", views, "--measure", "2",
                                         "--runs", str(runs), "--out", str(path), *options])
                except SystemExit as exc:
                    status = exc.code if isinstance(exc.code, int) else 1
                    if isinstance(exc.code, str):
                        print(exc.code, file=stderr)
            result = json.loads(path.read_text()) if path.exists() else None
        return status, result, stdout.getvalue(), stderr.getvalue(), link.commands

    def offline(self, args, **results):
        stdout, stderr = StringIO(), StringIO()
        with tempfile.TemporaryDirectory() as d:
            paths = {name: Path(d, name + ".json") for name in results}
            for name, result in results.items():
                paths[name].write_text(json.dumps(result))
            argv = [str(paths[arg]) if arg in paths else arg for arg in args]
            with redirect_stdout(stdout), redirect_stderr(stderr):
                status = bench.main(argv)
        return status, stdout.getvalue(), stderr.getvalue()

    def assert_cleanup(self, commands):
        """The run changed the setup, and the restore put the snapshot back: the generator's output off first."""
        self.assertIn("*RST", commands, "the run changes the setup")
        self.assertNotIn("*RST", restore_part(commands), "the restore sets the snapshot, it does not reset")
        self.assertEqual(commands[self.link.starts[-1]], bench.GEN_OFF, "the restore's connection starts with it")
        self.assertEqual(self.link.state, self.link.initial)

    def assert_trigger_failure(self, states, reason, *options, sweeps=(), runs=1, view="1ch-1us"):
        status, result, output, diagnostic, commands = self.fixture(
            states, "--triggered", *options, sweeps=sweeps, runs=runs)
        self.assertEqual(status, 1)
        self.assertIn(f"{view} repeat {runs}/{runs}", diagnostic)
        self.assertIn(reason, diagnostic)
        self.assertIsNotNone(result, "the failed run must write its result")
        self.assertIs(result["valid"], False)
        self.assertEqual(result["mode"], "triggered")
        self.assertEqual(result["failure"]["view"], view)
        self.assertEqual(result["failure"]["repeat"], runs)
        self.assertIn(reason, result["failure"]["message"])
        self.assertEqual(output, "")
        self.assert_cleanup(commands)
        return result

    def test_auto_still_reports_a_stalled_view(self):
        status, result, output, _, commands = self.fixture([(40, 35)] * 4)
        self.assertEqual(status, 0)
        self.assertNotIn("mode", result)
        self.assertNotIn("valid", result)
        self.assertEqual(result["views"]["1ch-1us"]["runs"][0]["used_s"], 0)
        self.assertTrue(output.startswith("1ch-1us "))
        self.assertIn(":TRIG:SWE AUTO", run_part(commands))
        self.assertNotIn(":TRIG:SWE?", run_part(commands))
        self.assert_cleanup(commands)

    def test_triggered_requires_normal_and_records_progress_in_each_repeat(self):
        states = [(40, 35), (41, 36), (43, 37), (44, 38)]
        status, result, output, _, commands = self.fixture(states * 2, "--triggered", runs=2)
        self.assertEqual(status, 0)
        self.assertEqual(result["mode"], "triggered")
        self.assertNotIn("valid", result)
        self.assertTrue(output.startswith("1ch-1us (triggered)"))
        rates = result["views"]["1ch-1us"]["runs"]
        self.assertEqual([(r["acq_s"], r["used_s"]) for r in rates], [(2, 1.5)] * 2)
        self.assertEqual([cmd for cmd in run_part(commands) if cmd.startswith(":TRIG:SWE") or cmd == ":SYST:STAT?"],
                         ([":TRIG:SWE NORM", ":TRIG:SWE?"] + [":SYST:STAT?"] * 4 + [":TRIG:SWE?"]) * 2)
        self.assert_cleanup(commands)

    def test_triggered_requires_normal_at_both_boundaries(self):
        for sweeps, boundary in [(("AUTO",), "start"), (("NORM", "SING"), "end")]:
            with self.subTest(boundary=boundary):
                self.assert_trigger_failure([(40, 35)] * 4, f"{boundary}: expected Normal sweep", sweeps=sweeps)

    def test_triggered_rejects_missing_counters_at_each_snapshot(self):
        for index, counts, name in ((0, None, "acquired"), (1, (41, None), "used"),
                                    (2, None, "acquired"), (3, (44, None), "used")):
            with self.subTest(index=index, counter=name):
                states = [(40, 35), (41, 36), (43, 37), (44, 38)]
                states[index] = counts
                self.assert_trigger_failure(states, f"missing {name} counter")

    def test_triggered_rejects_reset_even_if_the_counter_recovers(self):
        self.assert_trigger_failure([(40, 35), (45, 37), (44, 38), (46, 39)], "acquired counter reset")

    def test_triggered_rejects_a_reset_at_the_end(self):
        self.assert_trigger_failure([(40, 35), (41, 36), (43, 37), (44, 36)], "used counter reset")

    def test_triggered_rejects_startup_counts_without_interval_progress(self):
        self.assert_trigger_failure([(40, 35)] * 4, "acquired counter did not advance")

    def test_triggered_rejects_stalled_drawing_in_a_later_repeat(self):
        good = [(40, 35), (41, 36), (43, 37), (44, 38)]
        stalled = [(40, 35), (41, 35), (43, 35), (44, 35)]
        result = self.assert_trigger_failure(good * 3 + stalled, "used counter did not advance",
                                             "--views", "1ch-1us,1ch-1ms", runs=2, view="1ch-1ms")
        self.assertEqual(list(result["views"]), ["1ch-1us"])
        completed = result["views"]["1ch-1us"]
        self.assertEqual(len(completed["runs"]), 2)
        self.assertEqual(completed["summary"]["used_s"]["median"], 1.5)
        # the views' pipeline readings differ in time and count; their rates are alike
        without = lambda runs: [{k: v for k, v in r.items() if k != "pipeline"} for r in runs]  # noqa: E731
        self.assertEqual(without(result["failure"]["completed_runs"]), without(completed["runs"][:1]))

    def test_triggered_preserves_results_and_restores_after_a_failed_reply(self):
        counts = [(40, 35), (41, 36), (43, 37), (44, 38)]
        result = self.assert_trigger_failure(counts + [bench.LinkError("lost state reply")], "lost state reply",
                                             runs=2)
        self.assertEqual(result["failure"]["completed_runs"][0]["used_s"], 1.5)
        self.assertNotIn("not_restored", result)

    def test_identification_failure_changes_nothing_and_restores_nothing(self):
        for options in ((), ("--triggered",)):
            with self.subTest(options=options):
                error = bench.LinkError("lost identification reply")
                link = BenchLink([], errors={"*IDN?": error})
                if options:
                    status, result, output, diagnostic, commands = self.fixture([], *options, link=link)
                    self.assertEqual(status, 1)
                    self.assertEqual(output, "")
                    self.assertEqual(result["mode"], "triggered")
                    self.assertIn("lost identification reply", diagnostic)
                else:
                    status, _, _, diagnostic, commands = self.fixture([], link=link)
                    self.assertEqual(status, 1)
                    self.assertEqual(diagnostic, "device-bench: link lost: lost identification reply; the setup is "
                                                 "back as it was\n", "one line, no traceback")
                self.assertEqual(commands, ["*IDN?"], "before the snapshot nothing was changed")

    def test_triggered_identification_failure_saves_invalid_result(self):
        link = BenchLink([], errors={"*IDN?": bench.LinkError("lost identification reply")})
        status, result, _, diagnostic, _ = self.fixture([], "--triggered", link=link)
        self.assertIs(result["valid"], False)
        self.assertEqual(result["views"], {})
        self.assertEqual(result["failure"]["stage"], "identification")
        self.assertIn("*IDN?", diagnostic)

    def test_a_normal_run_restores_the_snapshot(self):
        status, result, _, diagnostic, commands = self.fixture([(40, 35)] * 8, views="4ch-1us-measure,4ch-1us-zoom")
        self.assertEqual((status, diagnostic), (0, ""))
        self.assertNotIn("not_restored", result)
        self.assertNotIn("valid", result)
        run = run_part(commands)
        for changed in (":MEAS:ITEM VPP,CHAN1", ":TIM:DEL:ENAB ON", ":SOUR:OUTP ON", ":CHAN2:DISP ON", ":RUN"):
            self.assertIn(changed, run)
        self.assert_cleanup(commands)
        restore = settings(restore_part(commands))
        self.assertEqual(restore[0], ":SOUR:OUTP OFF")
        self.assertNotIn(":SOUR:OUTP ON", restore, "an output that was off stays off")
        self.assertEqual(restore[-1], ":STOP", "the run state after the settings")
        self.assertLess(restore.index(":CHAN1:VERN 1"), restore.index(":CHAN1:SCAL 0.5"))
        self.assertLess(restore.index(":TIM:VERN 1"), restore.index(":TIM:SCAL 0.001"), "the fine switches first")
        self.assertLess(restore.index(":CHAN1:PROB 10"), restore.index(":CHAN1:SCAL 0.5"))
        self.assertLess(restore.index(":CHAN1:SCAL 0.5"), restore.index(":CHAN1:OFFS 0.2"))
        self.assertLess(restore.index(":TIM:SCAL 0.001"), restore.index(":TIM:DEL:SCAL 1e-05"))
        self.assertLess(restore.index(":TRIG:EDGE:SOUR CHAN2"), restore.index(":TRIG:EDGE:LEV 0.3"))
        # `*RST` puts the expansion reference back to the centre; the user's ground comes back before any scale moves
        self.assertEqual(DEFAULTS[":CHAN1:EXP?"], "CENT")
        vertical = [i for i, c in enumerate(restore)
                    if c.startswith(":CHAN") and c.split()[0].endswith((":SCAL", ":OFFS"))]
        self.assertEqual(len(vertical), 8)
        self.assertLess(restore.index(":CHAN1:EXP GND"), min(vertical), "the expansion reference before the scales")

    def test_a_partial_setup_failure_restores_the_snapshot(self):
        refused = bench.LinkError("no reply to the time base")
        link = BenchLink([], errors={":TIM:SCAL 1e-06": refused})
        status, _, _, diagnostic, commands = self.fixture([], link=link)
        self.assertEqual(status, 1)
        self.assertEqual(diagnostic, "device-bench: link lost: no reply to the time base; the setup is back as it "
                                     "was\n", "the run's own error comes out after the restore, as one line")
        self.assert_cleanup(commands)
        link = BenchLink([], errors={":TIM:SCAL 1e-06": refused})
        status, result, _, diagnostic, commands = self.fixture([], "--triggered", link=link)
        self.assertEqual(status, 1)
        self.assertIn("no reply to the time base", result["failure"]["message"])
        self.assertNotIn("not_restored", result)
        self.assert_cleanup(commands)

    def test_ctrl_c_mid_run_restores_the_snapshot(self):
        for options in ((), ("--triggered",)):
            with self.subTest(options=options):
                status, result, output, diagnostic, commands = self.fixture(
                    [(40, 35), (41, 36), KeyboardInterrupt()], *options)
                self.assertEqual(status, bench.INTERRUPTED)
                self.assertIn("interrupted (Ctrl-C); the setup is back as it was", diagnostic)
                self.assertIs(result["valid"], False, "an interrupted run is no result to compare")
                self.assertEqual(result["failure"]["stage"], "interrupted")
                self.assertNotIn("not_restored", result)
                self.assert_cleanup(commands)

    def test_an_initially_enabled_generator_output_is_restored(self):
        setup = dict(USER, **{":SOUR:OUTP?": "1", ":TRIG:STAT?": "AUTO", ":TRIG:SWE?": "AUTO"})
        link = BenchLink([(40, 35)] * 4, setup=setup)
        status, result, _, _, commands = self.fixture([], link=link)
        self.assertEqual(status, 0)
        self.assert_cleanup(commands)
        restore = settings(restore_part(commands))
        self.assertEqual((restore[0], restore[-1]), (":SOUR:OUTP OFF", ":SOUR:OUTP ON"))
        generator = [c for c in restore if c.startswith(":SOUR:")]
        self.assertEqual(generator, [":SOUR:OUTP OFF", ":SOUR:FUNC RAMP", ":SOUR:FUNC:SQU:DUTY 30",
                                     ":SOUR:FUNC:RAMP:SYMM 20", ":SOUR:FREQ 2500", ":SOUR:VOLT 0.8",
                                     ":SOUR:VOLT:OFFS 0.1", ":SOUR:MOD:AM:DEPT 80", ":SOUR:MOD:FM:DEV 50",
                                     ":SOUR:MOD:PM:DEV 45", ":SOUR:MOD:AM:INT:FREQ 10", ":SOUR:MOD:AM:INT:FUNC TRI",
                                     ":SOUR:MOD:TYP FM", ":SOUR:MOD 1", ":SOUR:OUTP ON"], "set with its output off")
        self.assertEqual(restore[-2], ":RUN")

    def test_an_output_not_confirmed_off_leaves_the_generator_alone(self):
        generator = tuple(bench.setting(q) for q, _ in bench.setup_items() if q.startswith(":SOUR:"))
        for was in ("1", "0"):
            for how in ("refused", "ignored"):
                with self.subTest(output=was, off=how):
                    setup = dict(USER, **{":SOUR:OUTP?": was})
                    link = BenchLink([(40, 35)] * 4, setup=setup, refuse=(bench.GEN_OFF,) if how == "refused" else ())
                    if how == "ignored":
                        apply = link.apply
                        link.apply = lambda command, apply=apply: None if command == bench.GEN_OFF else apply(command)
                    status, result, _, _, commands = self.fixture([], link=link)
                    self.assertEqual(status, bench.NOT_RESTORED)
                    restore = settings(restore_part(commands))
                    self.assertFalse([c for c in restore if c.startswith(":SOUR:") and c != bench.GEN_OFF],
                                     "no waveform is set and the output is not switched on with the output maybe on")
                    self.assertEqual(link.state[":SOUR:OUTP?"], "1")
                    self.assertEqual(link.state[":SOUR:FUNC?"], "SQU", "the generator stays as the run left it")
                    names = [q for q in link.initial if q.startswith(":SOUR:")]
                    self.assertEqual({q: v for q, v in link.state.items() if q not in names},
                                     {q: v for q, v in link.initial.items() if q not in names},
                                     "the rest of the setup is restored")
                    first = (f'{bench.GEN_OFF}: refused: -224,"Illegal parameter value"' if how == "refused"
                             else ":SOUR:OUTP: wanted '0' before the generator is set, reads '1'")
                    # the output in the order of its step: the switch off when it was off, on again when it was on
                    output = (":SOUR:OUTP",) if how == "ignored" and was == "0" else ()
                    left = ", ".join(output + generator + ((":SOUR:OUTP",) if was == "1" else ()))
                    self.assertEqual(result["not_restored"],
                                     [first, f"generator not set, its output not confirmed off; not restored: {left}"])

    def test_a_modulation_that_was_off_is_switched_off_without_a_type(self):
        setup = dict(USER, **{":SOUR:OUTP?": "1", ":SOUR:MOD:TYP?": "NONE", ":SOUR:MOD?": "0"})
        link = BenchLink([(40, 35)] * 4, setup=setup)
        status, result, _, _, commands = self.fixture([], link=link)
        self.assertEqual(status, 0)
        self.assertNotIn("not_restored", result)
        restore = settings(restore_part(commands))
        self.assertNotIn(":SOUR:MOD:TYP NONE", restore, "the setter does not take NONE")
        self.assertEqual(restore[-3:], [":SOUR:MOD 0", ":STOP", ":SOUR:OUTP ON"])

    def test_an_output_that_was_on_stays_off_when_the_generator_is_not_back(self):
        setup = dict(USER, **{":SOUR:OUTP?": "1"})
        cases = [("refused", ":SOUR:FREQ 2500", None, ':SOUR:FREQ 2500: refused: -224,"Illegal parameter value"'),
                 ("differs", ":SOUR:FREQ 2500", ":SOUR:FREQ 2000", ":SOUR:FREQ: wanted '2500', reads '2000'"),
                 ("clamped", ":SOUR:VOLT 0.8", ":SOUR:VOLT 0.5", ":SOUR:VOLT: wanted '0.8', reads '0.5'")]
        for how, command, taken, first in cases:
            with self.subTest(how=how):
                link = BenchLink([(40, 35)] * 4, setup=setup, refuse=() if taken else (command,))
                if taken:
                    apply = link.apply
                    link.apply = lambda c, apply=apply, command=command, taken=taken: apply(
                        taken if c == command else c)
                status, result, _, diagnostic, commands = self.fixture([], link=link)
                self.assertEqual(status, bench.NOT_RESTORED)
                self.assertNotIn(":SOUR:OUTP ON", settings(restore_part(commands)),
                                 "the output is not switched on with a setting of the run's waveform")
                self.assertEqual(link.state[":SOUR:OUTP?"], "0", "the output stays off")
                name = command.split()[0]
                line = f":SOUR:OUTP: left off, the generator does not read back as it was: {name}"
                self.assertEqual(result["not_restored"], [first, line])
                self.assertIn(f"device-bench: not restored: {line}", diagnostic)
                left = (name + "?", ":SOUR:OUTP?")
                self.assertEqual({q: v for q, v in link.state.items() if q not in left},
                                 {q: v for q, v in link.initial.items() if q not in left},
                                 "the rest of the setup, the other generator settings with it, is restored")

    def test_a_reply_timeout_mid_run_restores_on_a_new_connection(self):
        # the old socket refuses every read after the timeout: only a new connection can switch the output off
        link = BenchLink([(40, 35), (41, 36)], drop=":SYST:STAT?")
        status, result, _, diagnostic, commands = self.fixture([], "--triggered", link=link)
        self.assertEqual(status, 1)
        self.assertEqual(link.connected, 2)
        self.assertNotIn("not_restored", result)
        self.assertEqual(restore_part(commands)[0], bench.GEN_OFF)
        self.assert_cleanup(commands)

    def test_a_late_reply_after_ctrl_c_is_not_read_by_the_restore(self):
        status, result, _, diagnostic, commands = self.fixture([], link=BenchLink([(40, 35), LATE]))
        self.assertEqual(status, bench.INTERRUPTED)
        self.assertNotIn("not_restored", result)
        self.assert_cleanup(commands)

    def test_a_second_ctrl_c_waits_until_the_output_is_off(self):
        link = BenchLink([(40, 35), KeyboardInterrupt()], interrupt=(bench.GEN_OFF,))
        status, result, _, diagnostic, _ = self.fixture([], link=link)
        self.assertEqual(status, bench.NOT_RESTORED, "the second Ctrl-C stops the restore once the output is off")
        self.assertEqual(link.state[":SOUR:OUTP?"], "0", "the run's waveform does not stay on the output")
        first, unsent = result["not_restored"]
        total = len(bench.restore_steps(link.initial))
        self.assertEqual(first, f"Ctrl-C stopped the restore: the setup is only partly restored; 1 of {total} settings "
                         "confirmed, the rest is named here", "the output, read back off")
        self.assertTrue(unsent.startswith("not sent: :CHAN1:VERN, :CHAN1:EXP"))
        self.assertIn("device-bench: interrupted (Ctrl-C)", diagnostic)
        self.assertIs(signal.getsignal(signal.SIGINT), signal.default_int_handler, "Ctrl-C works again")

    def test_no_new_connection_for_the_restore_ends_with_three(self):
        link = BenchLink([(40, 35)] * 4, connections=1)
        status, result, _, diagnostic, _ = self.fixture([], link=link)
        self.assertEqual(status, bench.NOT_RESTORED)
        line = ("restore not started, no new connection: no SCPI on scope:5555: [Errno 61] Connection refused; "
                "nothing was set again, the generator's output may still be on")
        self.assertEqual(result["not_restored"], [line])
        self.assertIn(f"device-bench: not restored: {line}", diagnostic)

    def test_a_scope_without_generator_or_channels_three_and_four(self):
        link = BenchLink([(40, 35)] * 4, absent=(":SOUR", ":CHAN3", ":CHAN4"))
        status, result, _, diagnostic, commands = self.fixture([], link=link)
        self.assertEqual((status, diagnostic), (0, ""))
        self.assertEqual(link.state, link.initial)
        restore = commands[commands.index(":SYST:STAT?"):]
        restore = restore[len(restore) - restore[::-1].index(":SYST:STAT?"):]
        self.assertFalse([c for c in restore if c.startswith((":SOUR", ":CHAN3", ":CHAN4"))],
                         "what the scope lacks is neither asked nor set")

    def test_a_refused_query_does_not_shift_the_answers_after_it(self):
        # the refused query answers with its error and leaves it in the queue: two lines, both read by `ask`
        link = BenchLink([(40, 35)] * 4, absent=(":TIM:XY:Z",))
        status, result, _, diagnostic, commands = self.fixture([], link=link)
        self.assertEqual((status, diagnostic), (0, ""))
        self.assertNotIn("not_restored", result)
        self.assertNotIn(":TIM:XY:Z CHAN3", commands, "what the scope refuses is not set")
        self.assertIn(":TIM:MODE XY", settings(restore_part(commands)), "the next value is its own")
        self.assert_cleanup(commands)

    def test_an_arbitrary_waveform_is_named_and_its_output_stays_off(self):
        for was in ("1", "0"):
            with self.subTest(output=was):
                link = BenchLink([(40, 35)] * 4, setup=dict(USER, **{":SOUR:FUNC?": "ARB", ":SOUR:OUTP?": was}))
                status, result, _, _, commands = self.fixture([], link=link)
                self.assertEqual(status, bench.NOT_RESTORED)
                self.assertNotIn(":SOUR:OUTP ON", settings(restore_part(commands)))
                self.assertEqual(link.state[":SOUR:OUTP?"], "0", "the default table does not reach the output")
                self.assertEqual(link.state[":SOUR:FUNC?"], "ARB")
                lines = [":SOUR:ARB:DATA: the arbitrary waveform, cleared by *RST and read by no query, is not "
                         "restored; load it again"]
                if was == "1":
                    lines.append(":SOUR:OUTP: left off, the arbitrary waveform is not restored")
                self.assertEqual(result["not_restored"], lines)

    def test_a_refused_restore_names_what_needs_attention(self):
        link = BenchLink([(40, 35)] * 4, refuse=(":CHAN1:SCAL 0.5",))
        status, result, _, diagnostic, _ = self.fixture([], "--triggered", link=link)
        self.assertEqual(status, bench.NOT_RESTORED)
        line = ':CHAN1:SCAL 0.5: refused: -224,"Illegal parameter value"'
        self.assertEqual(result["not_restored"], [line])
        self.assertIn(f"device-bench: not restored: {line}", diagnostic)
        self.assertIs(result["valid"], False, "a triggered result with a setup not restored is invalid")
        self.assertNotEqual(link.state[":CHAN1:SCAL?"], "0.5")
        auto = BenchLink([(40, 35)] * 4, refuse=(":CHAN1:SCAL 0.5",))
        status, result, output, diagnostic, _ = self.fixture([], link=auto)
        self.assertEqual(status, bench.NOT_RESTORED)
        self.assertEqual(result["not_restored"], [line])
        self.assertTrue(output.startswith("1ch-1us "), "the measurement itself is reported")

    def test_a_read_back_that_differs_names_the_setting(self):
        link = BenchLink([(40, 35)] * 4)
        apply = link.apply
        link.apply = lambda command: apply(":TRIG:EDGE:LEV 0.25" if command == ":TRIG:EDGE:LEV 0.3" else command)
        status, result, _, _, _ = self.fixture([], link=link)
        self.assertEqual(status, bench.NOT_RESTORED)
        self.assertEqual(result["not_restored"], [":TRIG:EDGE:LEV: wanted '0.3', reads '0.25'"])

    def test_a_link_lost_in_the_restore_names_everything_not_confirmed(self):
        link = BenchLink([(40, 35), (41, 36), KeyboardInterrupt()], drop=":CHAN1:VERN 1")
        status, result, _, diagnostic, _ = self.fixture([], link=link)
        self.assertEqual(status, bench.NOT_RESTORED, "not 130: the setup needs attention")
        self.assertIn("device-bench: interrupted (Ctrl-C)", diagnostic)
        self.assertEqual(result["failure"]["stage"], "interrupted")
        first, unsent = result["not_restored"]
        self.assertTrue(first.startswith("the link to the scope was lost during the restore (connection closed): the "
                                         "setup is only partly restored; 1 of "), first)
        self.assertNotIn(":SOUR:OUTP", unsent, "the output read back off before the link was lost")
        self.assertTrue(unsent.startswith("not sent: :CHAN1:VERN, :CHAN1:EXP"), "the lost command did not go out")
        for name in (":CHAN1:SCAL", ":TIM:SCAL", ":TRIG:SWE", ":SYST:GET mdepth", ":TRIG:STAT"):
            self.assertIn(name, unsent)
        self.assertIn(f"device-bench: not restored: {first}", diagnostic)

    def test_a_link_lost_in_the_restore_says_what_was_sent_and_what_not(self):
        lost = "the link to the scope was lost during the restore (connection closed): the setup is only partly restored"
        total = len(bench.restore_steps(USER))
        for was in ("0", "1"):
            with self.subTest(output=was):
                setup = dict(USER, **{":SOUR:OUTP?": was})
                # the run fails on a lost link too: its message says so, not the name of an exception
                link = BenchLink([], setup=setup, drop=":CHAN1:SCAL 0.5",
                                 errors={":TIM:SCAL 1e-06": bench.LinkError("no reply to the time base")})
                status, result, _, diagnostic, commands = self.fixture([], link=link)
                self.assertEqual(status, bench.NOT_RESTORED)
                self.assertTrue(diagnostic.startswith("device-bench: link lost: no reply to the time base\n"), diagnostic)
                self.assertNotIn("LinkError", diagnostic)
                lines = result["not_restored"]
                # one setting a step, the output's either switched off (off before) or on again (on before)
                self.assertEqual(lines[0], f"{lost}; {1 if was == '0' else 0} of {total} settings confirmed, the rest is "
                                 "named here")
                output = [":SOUR:OUTP: left off, it was on before the run"] if was == "1" else []
                sent = [bench.setting(q) for q in (":CHAN1:VERN?", ":CHAN1:EXP?", ":CHAN1:DISP?", ":CHAN1:PROB?",
                                                   ":CHAN1:UNIT?", ":CHAN1:COUP?", ":CHAN1:BWL?", ":CHAN1:INV?")]
                self.assertEqual(lines[1:-1], output + ["sent, not read back: " + ", ".join(sent)])
                self.assertTrue(lines[-1].startswith("not sent: :CHAN1:SCAL, :CHAN1:OFFS, :CHAN1:BIAS, :CHAN2:DISP"))
                self.assertTrue(lines[-1].endswith(":TRIG:STAT"))
                self.assertEqual(link.state[":SOUR:OUTP?"], "0", "the output went off before the link was lost")
                self.assertIn(f"device-bench: not restored: {lines[0]}", diagnostic)

    def test_a_link_lost_before_the_output_reads_off_says_it_may_be_on(self):
        link = BenchLink([(40, 35)] * 4, setup=dict(USER, **{":SOUR:OUTP?": "1"}), drop=bench.GEN_OFF)
        status, result, _, diagnostic, _ = self.fixture([], link=link)
        self.assertEqual((status, link.state[":SOUR:OUTP?"]), (bench.NOT_RESTORED, "1"))
        first, output, unsent = result["not_restored"]
        self.assertTrue(first.startswith("the link to the scope was lost during the restore (connection closed): "
                                         "the setup is only partly restored; 0 of "), first)
        self.assertEqual(output, ":SOUR:OUTP: not confirmed off, the generator's output may still be on")
        self.assertTrue(unsent.startswith("not sent: :CHAN1:VERN"))
        self.assertIn(f"device-bench: not restored: {output}", diagnostic)

    def test_a_link_lost_after_the_output_goes_on_again_says_it_may_be_on(self):
        class OnDrop(BenchLink):
            """The connection drops on the restore's `:SOUR:OUTP ON` (the run sent the first): the scope may have
            taken it, so the output is no longer known to be off."""

            def send(self, command):
                if command == bench.GEN_ON and command in self.commands:
                    self.commands.append(command)
                    self.dead = True
                    raise bench.LinkError("connection closed")
                super().send(command)

        link = OnDrop([(40, 35)] * 4, setup=dict(USER, **{":SOUR:OUTP?": "1"}))
        status, result, _, _, _ = self.fixture([], link=link)
        self.assertEqual(status, bench.NOT_RESTORED)
        lines = result["not_restored"]
        self.assertIn(":SOUR:OUTP: not confirmed off, the generator's output may still be on", lines)
        self.assertNotIn(":SOUR:OUTP: left off, it was on before the run", lines)

    def test_a_link_lost_in_the_read_back_names_what_was_sent_and_not_read(self):
        class LateDrop(BenchLink):
            """The connection drops on the second `:TRIG:STAT?`: the restore's last read-back, the first is the
            snapshot's."""

            def send(self, command):
                if command == bench.RUN_STATE and command in self.commands:
                    self.commands.append(command)
                    self.dead = True
                    raise bench.LinkError("connection closed")
                super().send(command)

        link = LateDrop([(40, 35)] * 4)
        status, result, _, _, _ = self.fixture([], link=link)
        self.assertEqual(status, bench.NOT_RESTORED)
        total = len(bench.restore_steps(USER))
        self.assertEqual(result["not_restored"], [
            f"the link to the scope was lost during the restore (connection closed): the setup is only partly "
            f"restored; {total - 1} of {total} settings confirmed, the rest is named here",
            "sent, not read back: :TRIG:STAT"])

    def test_a_stale_error_does_not_drop_a_setting_from_the_snapshot(self):
        # an error left in the queue before the run (another client's, an earlier run's) is read away first; else
        # `ask` would take it for the refusal of the first query, and that setting would be neither restored nor named
        link = BenchLink([(40, 35)] * 4)
        link.queue.append('-113,"Undefined header"')
        status, result, _, diagnostic, commands = self.fixture([], link=link)
        self.assertEqual((status, diagnostic), (0, ""))
        self.assertNotIn("not_restored", result)
        self.assertIn(":CHAN1:VERN 1", settings(restore_part(commands)))
        self.assert_cleanup(commands)

    def test_a_command_that_leaves_two_errors_is_the_only_one_named(self):
        link = BenchLink([(40, 35)] * 4)
        apply = link.apply

        def twice(command):
            if command == ":CHAN1:SCAL 0.5":
                link.queue.extend(['-224,"Illegal parameter value"', '-221,"Settings conflict"'])
            else:
                apply(command)
        link.apply = twice
        status, result, _, _, _ = self.fixture([], link=link)
        self.assertEqual(status, bench.NOT_RESTORED)
        self.assertEqual(result["not_restored"], [':CHAN1:SCAL 0.5: refused: -224,"Illegal parameter value"'],
                         "the second error is read away, not blamed on the next command or read back")

    def test_a_state_line_gives_its_counters(self):
        s = bench.parse_state(STATE)
        self.assertEqual((s["frames"], s["acq"], s["used"], s["dropped"]), (1623, 289, 281, 7))
        self.assertEqual((s["step"], s["render"], s["fps"]), (2.2, 4.8, 29.9))
        self.assertTrue(bench.math.isnan(bench.parse_state("fps 30")["used"]), "a missing counter is NaN")
        self.assertEqual(s["k"], 1, "the live-compression factor")
        self.assertTrue(bench.math.isnan(bench.parse_state("fps 30")["k"]))

    def test_each_run_notes_the_waveform_type_and_the_compression_it_drew_with(self):
        status, result, _, _, commands = self.fixture([(40, 35)] * 4)
        self.assertEqual(status, 0)
        r = result["views"]["1ch-1us"]["runs"][0]
        self.assertEqual((r["display"], r["compress_k"]), ("DOTS", 1), "as `*RST` left it, from the last state line")
        self.assertNotIn(":DISP:TYPE AUTO", run_part(commands), "without --display the type stays as *RST set it")
        self.assertNotIn("display", result)
        self.assert_cleanup(commands)

    def test_display_sets_the_waveform_type_of_every_view_and_the_restore_puts_it_back(self):
        status, result, _, _, commands = self.fixture([(40, 35)] * 8, "--display", "AUTO", views="1ch-1us,4ch-1us")
        self.assertEqual(status, 0)
        run = settings(run_part(commands))
        resets = [i for i, c in enumerate(run) if c == "*RST"]
        starts = [i for i, c in enumerate(run) if c == ":RUN"]
        pins = [i for i, c in enumerate(run) if c == ":DISP:TYPE AUTO"]
        self.assertEqual(len(pins), 2, "once a view")
        for reset, pin, start in zip(resets, pins, starts):
            self.assertLess(reset, pin, "after *RST, which would undo it")
            self.assertLess(pin, start, "before the view runs")
        self.assertEqual([x["display"] for v in result["views"].values() for x in v["runs"]], ["AUTO", "AUTO"])
        self.assertEqual(result["display"], "AUTO")
        self.assertIn(":DISP:TYPE VECT", settings(restore_part(commands)), "the user's waveform type comes back")
        self.assert_cleanup(commands)

    def test_the_pipeline_answers_parse_by_their_formats(self):
        answers = pipeline_answers(2)
        count = bench.parse_count(answers[":SYST:PIP:COUN?"])
        self.assertEqual((count["acquired"], count["used"], count["dropped"], count["in_flight"]), (2000, 1980, 10, 10))
        stages = bench.parse_stages(answers[":SYST:PIP:STAG?"])
        self.assertEqual(stages["PAYL"], {"reads": 200, "frames": 1000, "bytes": 8_000_000})
        self.assertEqual(stages["STEP"], {"count": 60, "p50": 4e-3, "p99": 8e-3, "cpu_p50": 2e-3, "cpu_p99": 4e-3})
        self.assertIsNone(stages["REND"]["p50"], "9.9E37: nothing timed, not a time")
        pictures = bench.parse_pictures(answers[":SYST:PIP:PICT?"])
        self.assertEqual(len(pictures), 18)
        self.assertEqual((pictures["new"], pictures["latency_p50"], pictures["on_time_records_squared"]),
                         (60, 1.6e-2, 14336))
        self.assertIsNone(bench.parse_pictures(answers[":SYST:PIP:PICT?"].replace("1.600E-2", "9.9E37"))["latency_p50"])

    def test_every_field_of_the_pictures_answer_lands_under_its_name(self):
        # eighteen distinct values, in the order of docs/scpi.md: a field named for its neighbour shows here
        values = [str(i) for i in range(1, 19)]
        values[6], values[7] = "0.007", "0.008"
        got = bench.parse_pictures(",".join(values))
        self.assertEqual(list(got), list(bench.PICTURE_FIELDS))
        want = {"new": 1, "late": 2, "no_batch": 3, "blank": 4, "unknown": 5, "latency_count": 6, "latency_p50": 0.007,
                "latency_p99": 0.008, "pictures": 9, "records": 10, "records_squared": 11, "min": 12, "median": 13,
                "max": 14, "held_short": 15, "on_time_pictures": 16, "on_time_records": 17,
                "on_time_records_squared": 18}
        self.assertEqual(got, want)
        counts = bench.parse_count(",".join(str(i) for i in range(1, 12)))
        self.assertEqual(counts, dict(zip(bench.COUNT_FIELDS, range(1, 12))))

    def test_a_level_may_fall_between_two_readings_a_counter_may_not(self):
        first, later = bench.read_pipeline(FixedLink(pipeline_answers(1))), bench.read_pipeline(
            FixedLink(pipeline_answers(2)))
        self.assertEqual(bench.went_back(first, later), [])
        # the levels of the last pictures and the pictures in flight fall legitimately
        lower = copy.deepcopy(later)
        lower["pictures"].update(min=1, median=2, max=3, latency_p50=1e-3, latency_p99=2e-3)
        lower["count"]["in_flight"] = 0
        self.assertEqual(bench.went_back(first, lower), [])
        # a counter that falls is a restart or a broken counter
        for group, name in (("count", "acquired"), ("pictures", "on_time_records"), ("pictures", "held_short")):
            broken = copy.deepcopy(later)
            broken[group][name] = first[group][name] - 1
            self.assertEqual(len(bench.went_back(first, broken)), 1, name)
            self.assertIn(f"{group}.{name} went back", bench.went_back(first, broken)[0])

    def test_a_value_below_one_keeps_three_decimals(self):
        self.assertEqual(bench.fmt({"median": 0.04, "low": 0.04, "high": 0.04}), "0.040")
        self.assertEqual(bench.fmt({"median": 1.25, "low": 1.25, "high": 1.25}), "1.2")
        self.assertEqual(bench.fmt({"median": 1234.0, "low": 1234.0, "high": 1234.0}), "1,234")
        self.assertEqual(bench.short(0.0432), 0.043)
        self.assertEqual(bench.short(12.34), 12.3)

    def test_an_unparsable_pipeline_answer_is_refused(self):
        answers = pipeline_answers(1)
        for parse, text in ((bench.parse_count, "1,2,3"), (bench.parse_count, answers[":SYST:PIP:COUN?"] + ",4"),
                            (bench.parse_count, answers[":SYST:PIP:COUN?"].replace("1500", "-1")),
                            (bench.parse_count, answers[":SYST:PIP:COUN?"].replace("1500", "1.5e3")),
                            (bench.parse_stages, "STEP,1,1E-3,1E-3,1E-3,1E-3"),
                            (bench.parse_stages, answers[":SYST:PIP:STAG?"].replace("PAYL,100,", "PAYL,100,x")),
                            (bench.parse_stages, answers[":SYST:PIP:STAG?"].replace("4.000E-3", "fast", 1)),
                            (bench.parse_stages, "PAYL,1,2"),
                            (bench.parse_pictures, answers[":SYST:PIP:PICT?"].rsplit(",", 3)[0]),
                            (bench.parse_pictures, answers[":SYST:PIP:PICT?"].replace("1.600E-2", "-1"))):
            with self.subTest(text=text), self.assertRaises(ValueError):
                parse(text)

    def test_each_run_stores_the_pipeline_before_and_after_and_the_link_it_used(self):
        status, result, output, diagnostic, commands = self.fixture([(40, 35), (41, 36), (43, 37), (44, 38)])
        self.assertEqual((status, diagnostic), (0, ""))
        r = result["views"]["1ch-1us"]["runs"][0]
        before, after = r["pipeline"]["before"], r["pipeline"]["after"]
        self.assertEqual((before["count"]["acquired"], after["count"]["acquired"]), (1000, 1500))
        self.assertEqual((before["stages"]["PAYL"]["bytes"], after["stages"]["PAYL"]["bytes"]), (0, 4_000_000))
        self.assertEqual((before["pictures"]["new"], after["pictures"]["new"]), (0, 30))
        dt = after["t"] - before["t"]
        self.assertGreater(dt, 0)
        self.assertAlmostEqual(r["payload_bytes_s"], 4_000_000 / dt)
        self.assertAlmostEqual(r["reads_s"], 100 / dt)
        self.assertAlmostEqual(r["records_s"], 500 / dt)
        self.assertEqual(bench.LINK_BYTES_S, 500_000_000, "PCIe Gen1 x2 as negotiated, nominal 500 MB/s")
        self.assertAlmostEqual(r["link_share"], r["payload_bytes_s"] / 5e8)
        self.assertEqual(r["pipeline_errors"], [])
        self.assertAlmostEqual(result["views"]["1ch-1us"]["summary"]["link_share"]["median"], r["link_share"])
        for field in bench.COMPARED:
            self.assertIn(field, output, "the progress line of the view shows it")
        self.assert_cleanup(commands)

    def test_both_blind_time_estimates_come_from_the_applied_sample_count_and_rate(self):
        # the plan's example: 100 kpts at 2.5 MSa/s span 40 ms
        b = bench.blind_time(20.0, 10.0, "100000", "2.5E+06")
        self.assertAlmostEqual(b["span_s"], 0.04)
        self.assertAlmostEqual(b["acq_blind"], 0.2)
        self.assertAlmostEqual(b["shown_blind"], 0.6)
        self.assertAlmostEqual(bench.blind_time(50.0, 50.0, "100000", "2.5E+06")["acq_blind"], -1.0,
                               msg="not clamped: overlapping records show")
        for samples, rate in (("?", "2.5E+06"), ("100000", "0"), (None, None), ("100000", "9.9E37x")):
            with self.subTest(samples=samples, rate=rate):
                self.assertEqual(bench.blind_time(20.0, 10.0, samples, rate),
                                 {"span_s": None, "acq_blind": None, "shown_blind": None})
        status, result, _, _, _ = self.fixture([(40, 35), (41, 36), (43, 37), (44, 38)])
        r = result["views"]["1ch-1us"]["runs"][0]
        self.assertAlmostEqual(r["span_s"], 1000 / 1.25e9, msg="the fake's :ACQ:MDEP? over :ACQ:SRAT?")
        self.assertEqual((r["acquired"], r["used"]), (4, 3))
        self.assertAlmostEqual(r["acq_blind"], 1 - r["acq_s"] * r["span_s"])
        self.assertAlmostEqual(r["shown_blind"], 1 - r["used_s"] * r["span_s"])
        self.assertAlmostEqual(r["interval_s"], 4 / r["acq_s"])

    def test_a_sample_count_that_changes_in_the_interval_gives_no_estimate(self):
        a, b = {"t": 0.0, "acq": 0, "used": 0}, {"t": 2.0, "acq": 40, "used": 20}
        reading = lambda n: dict(bench.read_pipeline(FixedLink(pipeline_answers(n))))  # noqa: E731
        out = bench.pipeline({"acq_s": 20.0, "used_s": 10.0}, a, b, reading(0), reading(1), ("100000", "2.5E+06"),
                             ("200000", "2.5E+06"))
        self.assertEqual((out["acq_blind"], out["shown_blind"]), (None, None))
        self.assertIn("sample count and rate changed in the interval", out["pipeline_errors"][0])
        self.assertIsNotNone(out["payload_bytes_s"], "the link's rates do not depend on it")

    def test_a_missing_query_or_a_counter_going_back_is_absent_and_stated_never_zero(self):
        first, later = pipeline_answers(0), pipeline_answers(1)
        cases = {
            "refused": ([first, {k: v for k, v in later.items() if k != ":SYST:PIP:STAG?"}],
                        ":SYST:PIP:STAG? refused"),
            "unparsable": ([first, dict(later, **{":SYST:PIP:STAG?": "PAYL,1"})], ":SYST:PIP:STAG? unparsable"),
            "back": ([later, dict(first, **{":SYST:PIP:STAG?": first[":SYST:PIP:STAG?"]})],
                     "stages.PAYL.reads went back from 100 to 0"),
        }
        for name, (readings, reason) in cases.items():
            with self.subTest(name):
                link = BenchLink([(40, 35), (41, 36), (43, 37), (44, 38)], pipelines=readings)
                status, result, _, diagnostic, commands = self.fixture([], link=link)
                self.assertEqual(status, 0)
                r = result["views"]["1ch-1us"]["runs"][0]
                for key in ("payload_bytes_s", "reads_s", "records_s", "link_share"):
                    self.assertIsNone(r[key], key)
                self.assertIsNone(result["views"]["1ch-1us"]["summary"]["link_share"])
                self.assertTrue(any(reason in e for e in r["pipeline_errors"]), r["pipeline_errors"])
                self.assertIn(f"device-bench: 1ch-1us: {reason}", diagnostic)
                self.assertIsNotNone(r["acq_blind"], "the estimates come from the state line, not these queries")
                self.assert_cleanup(commands)
        link = BenchLink([(40, 35), (41, 36), (43, 37), (44, 30)])
        _, result, _, diagnostic, _ = self.fixture([], link=link)
        r = result["views"]["1ch-1us"]["runs"][0]
        self.assertEqual((r["used"], r["shown_blind"]), (None, None))
        self.assertIn("used counter of :SYST:STAT? went back by 5", diagnostic)

    def test_results_without_the_pipeline_fields_still_compare_and_check(self):
        old = run("old", v={"pics_s": 30.0, "used_s": 3600, "step_ms": 5.0, "opc_ms": 1.0})
        new = run("new", v={"pics_s": 30.0, "used_s": 3600, "step_ms": 5.0, "opc_ms": 1.0, "link_share": 0.2})
        new["views"]["v"]["summary"]["acq_blind"] = None
        for a, b in ((old, new), (new, old)):
            status, output, _ = self.offline(["--compare", "a", "b"], a=a, b=b)
            self.assertEqual(status, 0)
            self.assertIn("(1.00x)", output)
            status, output, _ = self.offline(["--check", "a", "--baseline", "b"], a=a, b=b)
            self.assertEqual((status, output.strip()), (0, "device-bench: 0 steps back against " + output.split()[-1]))

    def test_the_comparison_of_two_new_results_shows_the_new_fields(self):
        def new(label, **f):
            return run(label, v=dict({"pics_s": 30.0, "used_s": 3600, "step_ms": 5.0, "opc_ms": 1.0}, **f))
        # equal in the old fields, different in the new ones
        a = new("a", payload_bytes_s=4e6, reads_s=100.0, records_s=1000.0, link_share=0.04, acq_blind=0.2,
                shown_blind=0.6)
        b = new("b", payload_bytes_s=8e6, reads_s=300.0, records_s=2000.0, link_share=0.08, acq_blind=0.1,
                shown_blind=0.3)
        status, output, _ = self.offline(["--compare", "a", "b"], a=a, b=b)
        self.assertEqual(status, 0)
        for cell in ("payload_bytes_s a / b", "reads_s a / b", "records_s a / b", "1000.0 / 2000.0 (2.00x)", "4000000.0 / 8000000.0 (2.00x)", "100.0 / 300.0 (3.00x)", "0.04 / 0.08 (2.00x)", "0.2 / 0.1 (0.50x)",
                     "0.6 / 0.3 (0.50x)"):
            self.assertIn(cell, output)
        self.assertNotIn("0.0 / 0.1", output, "a share of 0.04 does not round to 0.0")

    def test_rates_are_counts_over_the_time_between(self):
        a = {"t": 10.0, "frames": 100, "used": 1000, "acq": 2000, "dropped": 50}
        b = {"t": 12.0, "frames": 160, "used": 8000, "acq": 9000, "dropped": 1050}
        r = bench.rates(a, b, [4.0, 5.0, 6.0], [2.0])
        self.assertEqual((r["pics_s"], r["used_s"], r["acq_s"], r["dropped_s"]), (30, 3500, 3500, 500))
        self.assertEqual((r["step_ms"], r["render_ms"]), (5.0, 2.0))

    def test_runs_summarise_as_median_and_spread(self):
        runs = [{k: float(i) for k in bench.FIELDS} for i in (3, 1, 2)]
        s = bench.summary(runs)["pics_s"]
        self.assertEqual((s["median"], s["low"], s["high"]), (2, 1, 3))

    def test_every_view_has_a_unique_name_and_sets_pick_them(self):
        names = [v[0] for v in bench.all_views()]
        self.assertEqual(len(names), len(set(names)))
        self.assertEqual(len(bench.pick("fork")), 18, "the 18 views of the comparison with the fork (#432)")
        self.assertEqual([v[0] for v in bench.pick("1ch-1ms,4ch-1us-zoom")], ["1ch-1ms", "4ch-1us-zoom"])
        with self.assertRaises(SystemExit):
            bench.pick("no-such-view")

    def test_the_comparison_shows_both_values_and_the_ratio(self):
        a = run("installed", **{"4ch-1us-peak": {"pics_s": 13.2, "used_s": 632}})
        b = run("main", **{"4ch-1us-peak": {"pics_s": 29.9, "used_s": 3642}})
        table = bench.compare(a, b, fields=("pics_s", "used_s"))
        self.assertIn("| 4ch-1us-peak | 13.2 / 29.9 (2.27x) | 632 / 3642 (5.76x) |", table)
        self.assertIn("pics_s installed / main (main ÷ installed)", table, "the header names the ratio's direction")

    def test_the_comparison_names_views_that_drew_with_other_work(self):
        def drew(label, display, k, **views):
            r = run(label, **views)
            for name in r["views"]:
                r["views"][name]["runs"] = [{"display": display, "compress_k": k}]
            return r
        fork = drew("fork", "AUTO", 4, v={"used_s": 3600}, w={"used_s": 30})
        main = drew("main", "DOTS", 1, v={"used_s": 3000}, w={"used_s": 30})
        main["views"]["w"]["runs"] = [{"display": "AUTO", "compress_k": 4}]
        table = bench.compare(fork, main, fields=("used_s",))
        self.assertIn("Not the same work (fork vs main):", table)
        self.assertIn("- v: display AUTO vs DOTS, compress k 4 vs 1", table)
        self.assertNotIn("- w:", table, "a view that drew alike is not named")
        unknown = drew("unknown", "DOTS", None, v={"used_s": 3000})
        self.assertNotIn("Not the same work", bench.compare(fork, unknown, fields=("used_s",)),
                         "an unknown compression factor is not judged")
        older = run("older", v={"used_s": 3000})
        self.assertNotIn("Not the same work", bench.compare(fork, older, fields=("used_s",)),
                         "a result written before the tool noted it is not judged")

    def test_unlike_sweeps_are_refused_in_either_order(self):
        auto = run("auto", v={"pics_s": 30.0})
        triggered = dict(run("normal", v={"pics_s": 10.0}), mode="triggered")
        for a, b in ((auto, triggered), (triggered, auto)):
            for args in (["--compare", "a", "b"], ["--check", "a", "--baseline", "b", "--subset"]):
                with self.subTest(a=a["label"], args=args):
                    status, output, diagnostic = self.offline(args, a=a, b=b)
                    self.assertEqual(status, 2)
                    self.assertEqual(output, "")
                    self.assertIn("sweep mode mismatch", diagnostic)

    def test_matching_sweeps_are_comparable(self):
        auto = run("legacy", v={"pics_s": 30.0})
        for a, b in ((auto, dict(auto, mode="auto")),
                     (dict(auto, mode="triggered"), dict(auto, mode="triggered"))):
            status, output, _ = self.offline(["--compare", "a", "b"], a=a, b=b)
            self.assertEqual(status, 0)
            self.assertIn("(1.00x)", output)
            status, output, _ = self.offline(["--check", "a", "--baseline", "b"], a=a, b=b)
            self.assertEqual(status, 0)
            self.assertIn("0 steps back", output)

    def test_invalid_results_are_refused_before_comparing(self):
        valid = dict(run("complete", v={"pics_s": 30.0}), mode="triggered")
        invalid = dict(valid, label="partial", valid=False, views={})
        for a, b in ((valid, invalid), (invalid, valid)):
            for args in (["--compare", "a", "b"], ["--check", "a", "--baseline", "b", "--subset"]):
                with self.subTest(a=a["label"], args=args):
                    status, output, diagnostic = self.offline(args, a=a, b=b)
                    self.assertEqual(status, 2)
                    self.assertEqual(output, "")
                    self.assertIn("invalid result 'partial'", diagnostic)
        status, output, diagnostic = self.offline(["--check", "a"], a=invalid)
        self.assertEqual((status, output), (2, ""))
        self.assertIn("invalid result 'partial'", diagnostic)

    def test_a_view_the_run_lacks_is_a_step_back_unless_it_is_a_subset(self):
        base = run("base", v={"pics_s": 30.0}, w={"pics_s": 30.0})
        part = run("part", v={"pics_s": 30.0})
        self.assertEqual(bench.regressions(part, base), ["w: not in the run"])
        self.assertEqual(bench.regressions(part, base, subset=True), [])
        no_field = run("nf", v={"used_s": 3600}, w={"pics_s": 30.0})
        self.assertEqual(bench.regressions(no_field, base), ["v: no pics_s in the run"])

    def test_a_step_back_is_found_and_noise_is_not(self):
        base = run("base", v={"pics_s": 30.0, "used_s": 3600, "step_ms": 5.0, "opc_ms": 1.0})
        same = run("same", v={"pics_s": 29.5, "used_s": 3200, "step_ms": 6.0, "opc_ms": 2.5})
        self.assertEqual(bench.regressions(same, base), [], "within the limits")
        worse = run("worse", v={"pics_s": 12.0, "used_s": 600, "step_ms": 80.0, "opc_ms": 30.0})
        found = bench.regressions(worse, base)
        self.assertEqual([x.split(":")[1].split()[0] for x in found], ["pics_s", "used_s", "step_ms", "opc_ms"])

    def test_check_against_a_baseline_ends_with_one_on_a_step_back(self):
        base = run("base", v={"pics_s": 30.0})
        with tempfile.TemporaryDirectory() as d:
            for name, r in (("base", base), ("good", run("good", v={"pics_s": 30.0})),
                            ("bad", run("bad", v={"pics_s": 10.0}))):
                Path(d, name + ".json").write_text(json.dumps(r))
            call = lambda r: subprocess.run(  # noqa: E731
                [sys.executable, str(ROOT / "tools/device-bench.py"), "--check", str(Path(d, r + ".json")),
                 "--baseline", str(Path(d, "base.json"))], capture_output=True, text=True)
            self.assertEqual(call("good").returncode, 0)
            bad = call("bad")
            self.assertEqual(bad.returncode, 1)
            self.assertIn("STEP BACK v: pics_s", bad.stdout)
            other = run("other", v={"pics_s": 30.0})
            other["model"] = "DHO804"
            Path(d, "other.json").write_text(json.dumps(other))
            self.assertEqual(call("other").returncode, 2, "a run of another model is not checked against this one")

    def test_bench_builds_sets_label_and_file_itself(self):
        call = lambda *a: subprocess.run(["sh", str(ROOT / "tools/bench-builds.sh"), *a],  # noqa: E731
                                         capture_output=True, text=True)
        self.assertEqual(call().returncode, 2, "without ip and refs: the usage")
        refused = call("192.0.2.1", "a", "b", "--out", "x.json")
        self.assertEqual(refused.returncode, 2)
        self.assertIn("is set per build", refused.stderr)


if __name__ == "__main__":
    unittest.main()
