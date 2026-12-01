# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""device-bench.py without a scope: the timing and trigger checks, output, and comparisons against a baseline."""
from contextlib import redirect_stderr, redirect_stdout
import importlib.util
from io import StringIO
import json
from pathlib import Path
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


class Clock:
    def __init__(self):
        self.now = 0.0

    def sleep(self, seconds):
        self.now += seconds

    def read(self):
        return self.now


class BenchLink:
    """SCPI replies use the settings choice and the counters of the OOS state line."""

    def __init__(self, states, sweeps=(), errors=None):
        self.states = iter(states)
        self.sweeps = iter(sweeps)
        self.errors = errors or {}
        self.commands = []
        self.sweep = "AUTO"

    def send(self, command):
        self.commands.append(command)
        if command in self.errors:
            raise self.errors[command]
        if command in ("*RST", ":TRIG:SWE AUTO"):
            self.sweep = "AUTO"
        elif command == ":TRIG:SWE NORM":
            self.sweep = "NORM"

    def query(self, command):
        self.send(command)
        if command == ":TRIG:SWE?":
            return next(self.sweeps, self.sweep)
        if command == ":SYST:STAT?":
            counts = next(self.states)
            if isinstance(counts, bench.LinkError):
                raise counts
            counters = "" if counts is None else f"acquired {counts[0]}"
            if counts is not None and counts[1] is not None:
                counters += f" used {counts[1]} dropped 0"
            return STATE.replace("acquired 289 used 281 dropped 7", counters)
        return {"*IDN?": "OOS,DHO804,,test", "*OPC?": "1", ":TIM:SCAL?": "1e-6",
                ":ACQ:SRAT?": "1250000000", ":ACQ:MDEP?": "1000"}[command]


def run(label, **views):
    """A result as `bench` writes it: per view the medians given (low = high = median)."""
    return {"label": label, "views": {v: {"summary": {k: {"median": x, "low": x, "high": x} for k, x in f.items()}}
                                     for v, f in views.items()}}


class Bench(unittest.TestCase):
    def fixture(self, states, *options, sweeps=(), runs=1, link=None):
        clock = Clock()
        if link is None:
            link = BenchLink(states, sweeps)
        stdout, stderr = StringIO(), StringIO()
        with tempfile.TemporaryDirectory() as d:
            path = Path(d, "run.json")
            with patch.object(bench, "Link", return_value=link), patch.multiple(
                bench.time, sleep=clock.sleep, monotonic=clock.read, time=clock.read, perf_counter=clock.read,
            ), redirect_stdout(stdout), redirect_stderr(stderr):
                try:
                    status = bench.main(["--host", "scope", "--views", "1ch-1us", "--measure", "2",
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
        self.assertEqual(commands[-3:], ["*RST", ":SOUR:OUTP OFF", "*OPC?"])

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
        self.assertIn(":TRIG:SWE AUTO", commands)
        self.assertNotIn(":TRIG:SWE?", commands)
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
        self.assertEqual([cmd for cmd in commands if cmd.startswith(":TRIG:SWE") or cmd == ":SYST:STAT?"],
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
        self.assertEqual(result["failure"]["completed_runs"], completed["runs"][:1])

    def test_triggered_preserves_results_and_attempts_cleanup_on_link_failure(self):
        counts = [(40, 35), (41, 36), (43, 37), (44, 38)]
        send = BenchLink.send

        def fail_final_reset(link, command):
            send(link, command)
            if command == "*RST" and link.commands[-2] == ":SYST:STAT?":
                raise bench.LinkError("could not reset")

        with patch.object(BenchLink, "send", fail_final_reset):
            result = self.assert_trigger_failure(counts + [bench.LinkError("lost state reply")], "lost state reply",
                                                 runs=2)
        self.assertEqual(result["failure"]["completed_runs"][0]["used_s"], 1.5)
        self.assertEqual(result["failure"]["cleanup_errors"], ["*RST: could not reset"])

    def test_triggered_identification_failure_saves_invalid_result_and_attempts_cleanup(self):
        for cleanup_fails in (False, True):
            with self.subTest(cleanup_fails=cleanup_fails):
                errors = {"*IDN?": bench.LinkError("lost identification reply")}
                if cleanup_fails:
                    errors["*RST"] = bench.LinkError("could not reset")
                link = BenchLink([], errors=errors)
                status, result, output, diagnostic, commands = self.fixture([], "--triggered", link=link)
                self.assertEqual(status, 1)
                self.assertEqual(commands[0], "*IDN?")
                self.assertEqual(len(commands), 4)
                self.assert_cleanup(commands)
                self.assertEqual(output, "")
                self.assertIsNotNone(result, "the failed run must write its result")
                self.assertEqual(result["mode"], "triggered")
                self.assertIs(result["valid"], False)
                self.assertEqual(result["views"], {})
                self.assertEqual(result["failure"]["stage"], "identification")
                self.assertIn("lost identification reply", result["failure"]["message"])
                self.assertIn("*IDN?", diagnostic)
                self.assertIn("lost identification reply", diagnostic)
                if cleanup_fails:
                    self.assertEqual(result["failure"]["cleanup_errors"], ["*RST: could not reset"])
                    self.assertIn("cleanup: *RST: could not reset", diagnostic)
                else:
                    self.assertNotIn("cleanup_errors", result["failure"])

    def test_auto_identification_failure_propagates_original_error_after_cleanup(self):
        error = bench.LinkError("lost identification reply")
        link = BenchLink([], errors={"*IDN?": error, "*RST": bench.LinkError("could not reset")})
        with self.assertRaises(bench.LinkError) as raised:
            self.fixture([], link=link)
        self.assertIs(raised.exception, error)
        self.assertEqual(link.commands[0], "*IDN?")
        self.assertEqual(len(link.commands), 4)
        self.assert_cleanup(link.commands)

    def test_a_state_line_gives_its_counters(self):
        s = bench.parse_state(STATE)
        self.assertEqual((s["frames"], s["acq"], s["used"], s["dropped"]), (1623, 289, 281, 7))
        self.assertEqual((s["step"], s["render"], s["fps"]), (2.2, 4.8, 29.9))
        self.assertTrue(bench.math.isnan(bench.parse_state("fps 30")["used"]), "a missing counter is NaN")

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
