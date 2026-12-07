# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""flicker-meter.py without a scope: the two answers parsed, the figures, the screenshots, a run and the comparison."""
from contextlib import redirect_stderr, redirect_stdout
import importlib.util
from io import StringIO
import json
from pathlib import Path
import struct
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("flicker_meter", ROOT / "tools/flicker-meter.py")
fm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fm)

# answers of a DHO924S with the GPU drawing (the serial number of `*IDN?` replaced)
PICTURES = "6276,0,32366,13,0,0,9.9E37,9.9E37"
STATE = ("fps 32.5 frames 38655 records 6276 run Run status Auto t 1190.5 step 1.5 ms (acq 0.5 draw 0.4) render 2.7 ms "
         "present 0.0 ms edges 0 0 0 6276 off 0 0 parts meas 0.0 analyse 0.0 pane 0.0 max 0.3 ms gpu layers 0.5 copy "
         "0.3 wait 0.0 (upload 0.5 draw 5.0 read 0.0) ms pipeline Batch interp Exact acquired 6277 used 6276 dropped 1 "
         "measured 0 compress k 1 dma timeouts 0 gpu panel 5.5 ms graphics gpu hdmi off")
IDN = "RIGOL TECHNOLOGIES,DHO924S,SERIAL,oos-ui 0.2.3"


def counts(new=0, late=0, no_batch=0, blank=0, unknown=0):
    return {"new": new, "late": late, "no_batch": no_batch, "blank": blank, "unknown": unknown, "latency_count": 0}


def bmp(rows):
    """A 24-bit bottom-up BMP of `rows` (top first) of (r, g, b) pixels."""
    h, w = len(rows), len(rows[0])
    stride = (w * 3 + 3) & ~3
    data = b"".join(bytes(c for r, g, b in row for c in (b, g, r)).ljust(stride, b"\0") for row in reversed(rows))
    return b"BM" + struct.pack("<IHHI", 54 + len(data), 0, 0, 54) + struct.pack("<IiiHH", 40, w, h, 1, 24) + \
        bytes(24) + data


class Scope:
    """A scope that answers the tool's queries; each PICTures query adds the next step of `steps` (a class name or
    None) to the counters, and one query of `change` answers differently after the start."""

    def __init__(self, steps, change=None):
        self.steps, self.change, self.sent, self.n = list(steps), change, [], counts()
        self.views = 0

    def query(self, q):
        self.sent.append(q)
        if q == "*IDN?":
            return IDN
        if q == fm.PICTURES:
            step = self.steps.pop(0) if self.steps else None
            if step:
                self.n[step] += 1
            return ",".join(str(self.n[k]) for k in fm.CLASSES) + ",0,9.9E37,9.9E37"
        if q == fm.STATE:
            return STATE
        if q == self.change:
            self.views += 1
            return "0" if self.views == 1 else "1"
        return "0"

    def block(self, q):
        self.sent.append(q)
        return bmp([[(255, 255, 0), (40, 40, 40)]])


class Clock:
    def __init__(self):
        self.now = 100.0

    def read(self):
        return self.now

    def sleep(self, s):
        self.now += s


class FlickerMeterTest(unittest.TestCase):
    def test_a_pictures_answer_gives_its_counters(self):
        p = fm.parse_pictures(PICTURES)
        self.assertEqual([p[k] for k in fm.CLASSES], [6276, 0, 32366, 13, 0])
        with self.assertRaises(ValueError):
            fm.parse_pictures("6276,0")

    def test_a_state_answer_gives_the_times(self):
        s = fm.bench.parse_state(STATE)
        self.assertEqual((s["fps"], s["step"], s["render"], s["present"], s["panel"]), (32.5, 1.5, 2.7, 0.0, 5.5))
        self.assertTrue(fm.math.isnan(fm.bench.parse_state("fps 30")["panel"]), "no GPU, no panel time")

    def test_the_figures_of_steps_one_poll_each(self):
        m = fm.Meter(0.0, counts())
        seq = ["new", "no_batch", "no_batch", "new", "late", "new", "blank", "new"]
        n = counts()
        for i, c in enumerate(seq):
            n[c] += 1
            m.pictures(0.25 * (i + 1), dict(n))
        f = m.figures()
        self.assertEqual(f["steps"], 8)
        # new|kept kept|new|kept|new|blank|new: six changes of kind
        self.assertEqual(f["flip_share"], 6 / 8)
        self.assertEqual((f["new_share"], f["late_share"], f["ambiguous_share"]), (0.5, 1 / 8, 0.0))
        self.assertEqual(f["blank_per_min"], 1 / (2.0 / 60))
        self.assertEqual([s["new"] for s in m.seconds], [1, 2, 1])
        self.assertEqual(f["new_per_s"], 1.5, "the whole seconds only")
        self.assertEqual(f["new_per_s_var"], 0.25)
        self.assertEqual((f["new_gap_p95_ms"], f["new_gap_max_ms"]), (750, 750))

    def test_kinds_mixed_in_one_poll_count_the_fewest_flips(self):
        m = fm.Meter(0.0, counts())
        m.pictures(0.1, counts(new=1))
        m.pictures(0.2, counts(new=2, no_batch=1, blank=1))
        f = m.figures()
        # new, then new+kept+blank in an unknown order: at least two changes
        self.assertEqual(f["flip_share"], 2 / 4)
        self.assertEqual(f["ambiguous_share"], 3 / 4)
        m.pictures(0.3, counts(new=2, no_batch=2, blank=1))
        self.assertEqual(m.flips, 2, "the kind after a mixed poll is unknown: no flip counted")
        with self.assertRaises(ValueError):
            m.pictures(0.4, counts())

    def test_a_screenshot_counts_its_coloured_pixels(self):
        grey, yellow = (60, 60, 60), (255, 255, 0)
        a = fm.trace_mask(bmp([[yellow, grey, grey], [grey, yellow, grey]]))
        self.assertEqual(a.bit_count(), 2)
        m = fm.Meter(0.0, counts())
        full, part = [[yellow, yellow], [yellow, yellow]], [[yellow, grey], [grey, grey]]
        for rows in (full, part, full, full):
            m.shot(bmp(rows))
        f = m.figures()
        self.assertEqual(f["shot_drop_share"], 0.25, "the shot with a quarter of the trace")
        self.assertAlmostEqual(f["shot_diff_mean"], (0.75 + 0.75 + 0) / 3)
        self.assertGreater(f["shot_px_cv"], 0)

    def test_the_view_queries_follow_the_model(self):
        self.assertIn(":LA:STAT?", fm.view_queries("DHO924S"))
        self.assertNotIn(":LA:STAT?", fm.view_queries("DHO804"), "no logic analyser port: refused")
        self.assertNotIn(":CHAN3:DISP?", fm.view_queries("DHO802"))
        self.assertIn(":CHAN4:DISP?", fm.view_queries("DHO814"))

    def test_a_run_only_asks(self):
        scope, clock = Scope(["new", "no_batch", "no_batch"] * 100), Clock()
        r = fm.run(scope, seconds=3, poll=0.01, shots=1, clock=clock.read, sleep=clock.sleep)
        self.assertTrue(all(q.endswith("?") for q in scope.sent), "every command a query")
        self.assertIn(fm.SHOT, scope.sent)
        self.assertTrue(r["valid"])
        self.assertEqual((r["model"], r["version"], r["run"]), ("DHO924S", "oos-ui 0.2.3", "Run"))
        self.assertNotIn("SERIAL", json.dumps(r), "the serial number stays out of the result")
        self.assertAlmostEqual(r["figures"]["new_share"], 1 / 3, places=2)
        self.assertEqual(len(r["states"]), 2, "one state a second, after the first second")
        self.assertIn("flips", fm.summary(r))
        with self.assertRaises(ValueError):
            fm.query(scope, ":TIM:SCAL 1")

    def test_a_view_changed_during_the_run_makes_it_invalid(self):
        clock = Clock()
        r = fm.run(Scope([], change=":CHAN2:DISP?"), seconds=2, clock=clock.read, sleep=clock.sleep)
        self.assertFalse(r["valid"])
        self.assertEqual(r["view_changed"], [":CHAN2:DISP? 0 -> 1"])
        self.assertIn("INVALID", fm.summary(r))

    def test_compare_prints_the_ratios(self):
        clock = Clock()
        a = fm.run(Scope(["new", "no_batch"] * 300), seconds=3, clock=clock.read, sleep=clock.sleep)
        b = fm.run(Scope(["new"] * 600), seconds=3, clock=clock.read, sleep=clock.sleep)
        a["label"], b["label"] = "main", "fix"
        table, warn = fm.compare(a, b)
        self.assertEqual(warn, [])
        self.assertIn("| new | 50.0% | 100.0% | 2.00x |", table)
        self.assertRegex(table, r"\| flips \| 99\.\d% \| 0\.0% \| 0\.00x \|", "the first step has no flip")
        b["poll"] = 0.05
        with tempfile.TemporaryDirectory(prefix="flk-") as d:
            pa, pb = Path(d, "a.json"), Path(d, "b.json")
            pa.write_text(json.dumps(a))
            pb.write_text(json.dumps(b))
            out, err = StringIO(), StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                status = fm.main(["--compare", str(pa), str(pb)])
        self.assertEqual(status, 2, "a different poll is not comparable")
        self.assertIn("poll differs", err.getvalue())
        self.assertIn("2.00x", out.getvalue())


if __name__ == "__main__":
    unittest.main()
