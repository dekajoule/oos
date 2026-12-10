# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""flicker-meter.py without a scope: the two answers parsed, the figures, the screenshots, runs against a fake scope on
a fake clock, and the comparison."""
from contextlib import redirect_stderr, redirect_stdout
import importlib.util
from io import StringIO
import json
import random
import re
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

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
DARK, GRID, YELLOW = (12, 12, 14), (60, 60, 60), (240, 228, 66)
# what else the plot may show: a badge in CH2's colour (CH2 off), a white label, a red status mark
BADGES = ((46, 196, 160), (255, 255, 255), (224, 64, 64))
SMALL = (0, 0, 12, 6)  # the whole of the test pictures


def counts(new=0, late=0, no_batch=0, blank=0, unknown=0):
    return {"new": new, "late": late, "no_batch": no_batch, "blank": blank, "unknown": unknown, "latency_count": 0}


def bmp(rows):
    """A 24-bit bottom-up BMP of `rows` (top first) of (r, g, b) pixels."""
    h, w = len(rows), len(rows[0])
    stride = (w * 3 + 3) & ~3
    data = b"".join(bytes(c for r, g, b in row for c in (b, g, r)).ljust(stride, b"\0") for row in reversed(rows))
    return b"BM" + struct.pack("<IHHI", 54 + len(data), 0, 0, 54) + struct.pack("<IiiHH", 40, w, h, 1, 24) + \
        bytes(24) + data


def picture(level=1.0, trace=range(2, 10), row=3, noise=None):
    """A 12 x 6 screen: a grid row, the badges, and CH1's trace in `row`
    at `level` of its brightness, each pixel times 1 + noise[x] when `noise` is given."""
    rows = [[DARK] * 12 for _ in range(6)]
    rows[5] = [GRID] * 12
    rows[0][:3] = BADGES
    for x in trace:
        k = level * (1 + (noise[x] if noise else 0))
        rows[row][x] = tuple(min(255, int(c * k)) for c in YELLOW)
    return bmp(rows)


def lit(values):
    return len(values) - values.count(0)


def shots(pictures):
    s = fm.Shots(SMALL, (1,))
    for p in pictures:
        s.add(p, 0.2)
    return s.figures()


class Clock:
    def __init__(self):
        self.now = 100.0

    def read(self):
        return self.now

    def sleep(self, s):
        self.now += s


class Scope:
    """A scope on a fake clock that steps 30 times a second, each step of the kind `kind(n)` (n from 0), answers the
    tool's queries, and costs `shot_s` of the clock for a screenshot. `answers` overrides a query: a function of the
    seconds since the first query, or `stop_at` turns the run state to Stop. With `records`, a function of the step
    that gives (records, on time) for each new picture, the answer has the 18 fields: the sums of all new pictures, the
    fewest, median and most of the last 256, and the sums of those on time; without it the first 8."""

    def __init__(self, clock, kind=lambda n: "new", shot_s=0.2, answers=None, stop_at=None, drop_at=None,
                 pictures=None, records=None):
        self.clock, self.kind, self.shot_s, self.answers = clock, kind, shot_s, answers or {}
        self.stop_at, self.drop_at, self.shots = stop_at, drop_at, pictures or [picture()]
        self.sent, self.n, self.steps, self.t0, self.shot_at = [], counts(), 0, clock.now, []
        self.records, self.held = records, []

    def sums(self):
        """Fields 9 to 18 of the answer for the new pictures so far."""
        r = [x for x, _ in self.held]
        ok = [x for x, on_time in self.held if on_time]
        last = sorted(r[-256:])
        return [len(r), sum(r), sum(x * x for x in r), last[0] if last else 0, last[len(last) // 2] if last else 0,
                last[-1] if last else 0, 0, len(ok), sum(ok), sum(x * x for x in ok)]

    def query(self, q):
        self.sent.append(q)
        s = self.clock.now - self.t0
        if self.drop_at is not None and s >= self.drop_at:
            raise fm.LinkError("connection closed during the reply to ':SYST:PIP:PICT?'")
        if q in self.answers:
            return self.answers[q](s)
        if q == "*IDN?":
            return IDN
        if q == fm.PICTURES:
            while self.steps < int(s * 30):
                kind = self.kind(self.steps)
                self.n[kind] += 1
                if kind == "new" and self.records:
                    self.held.append(self.records(self.steps))
                self.steps += 1
            tail = ["0", "9.9E37", "9.9E37"] + ([str(x) for x in self.sums()] if self.records else [])
            return ",".join([str(self.n[k]) for k in fm.CLASSES] + tail)
        if q == ":CHAN1:DISP?":
            return "1"
        if q == fm.STATE:
            return STATE.replace("run Run", "run Stop") if self.stop_at is not None and s >= self.stop_at else STATE
        return "0"

    def block(self, q):
        self.sent.append(q)
        self.shot_at.append(self.clock.now - self.t0)
        self.clock.now += self.shot_s
        shot = self.shots[0]
        self.shots = self.shots[1:] + [shot]
        return shot


def run(seconds=10, shots=0, area=SMALL, **kw):
    clock = Clock()
    scope = Scope(clock, **kw)
    r = fm.run(scope, seconds=seconds, poll=0.01, shots=shots, area=area, clock=clock.read, sleep=clock.sleep,
               rng=random.Random(7))
    return r, scope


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

    def test_the_view_queries_follow_the_model(self):
        self.assertIn(":LA:STAT?", fm.view_queries("DHO924S"))
        self.assertNotIn(":LA:STAT?", fm.view_queries("DHO804"), "no logic analyser port: refused")
        self.assertNotIn(":CHAN3:DISP?", fm.view_queries("DHO802"))
        self.assertIn(":CHAN4:OFFS?", fm.view_queries("DHO814"))
        unknown = fm.view_queries("?")
        self.assertNotIn(":CHAN3:SCAL?", unknown, "a model not recognised: the two channels every model has")
        self.assertNotIn(":LA:STAT?", unknown)
        for q in (":CHAN1:SCAL?", ":CHAN1:OFFS?", ":TRIG:MODE?", ":TRIG:EDGE:SOUR?", ":TRIG:EDGE:LEV?",
                  ":TRIG:EDGE:SLOP?"):
            self.assertIn(q, unknown)

    def test_a_run_only_asks(self):
        r, scope = run(seconds=3, shots=1)
        self.assertTrue(all(q.endswith("?") for q in scope.sent), "every command a query")
        self.assertIn(fm.SHOT, scope.sent)
        self.assertTrue(r["valid"])
        self.assertEqual((r["model"], r["version"], r["run"]), ("DHO924S", "oos-ui 0.2.3", "Run"))
        self.assertNotIn("SERIAL", json.dumps(r), "the serial number stays out of the result")
        self.assertIn("flips", fm.summary(r))
        with self.assertRaises(ValueError):
            fm.query(scope, ":TIM:SCAL 1")

    def test_screenshots_leave_the_gaps_and_flips_as_they_are(self):
        # a new picture every step (33 ms), a screenshot costs 0.2 s in which no poll is made
        plain, _ = run(seconds=20)
        shot, _ = run(seconds=20, shots=2)
        for r in (plain, shot):
            self.assertLessEqual(r["figures"]["new_gap_max_ms"], 41, "a poll of 10 ms past a step of 33 ms")
            self.assertEqual(r["figures"]["flip_share"], 0)
        self.assertEqual(plain["figures"]["new_gap_p95_ms"], shot["figures"]["new_gap_p95_ms"])
        self.assertGreater(shot["figures"]["shot_excluded_share"], 0.05, "the polls across a screenshot are left out")
        self.assertIsNone(plain["figures"]["shot_excluded_share"])
        self.assertAlmostEqual(shot["figures"]["new_share"], 1.0)

    def test_a_run_stopped_half_way_is_invalid(self):
        r, _ = run(seconds=6, stop_at=3.0, kind=lambda n: "new" if n < 90 else "no_batch")
        self.assertFalse(r["valid"])
        self.assertEqual(r["view_changed"], ["run state Run -> Stop at 3 s"])
        self.assertIn("INVALID", fm.summary(r))

    def test_a_run_stopped_at_the_end_is_invalid(self):
        r, _ = run(seconds=3, stop_at=3.0)
        self.assertFalse(r["valid"], "the STATe answer after the last poll counts too")

    def test_a_scale_or_trigger_changed_during_the_run_makes_it_invalid(self):
        for q in (":TIM:OFFS?", ":TIM:DEL:SCAL?", ":TIM:DEL:OFFS?", ":CHAN1:SCAL?", ":CHAN2:OFFS?", ":TRIG:EDGE:LEV?",
                  ":TRIG:EDGE:SOUR?", ":TRIG:EDGE:SLOP?", ":TRIG:MODE?"):
            r, _ = run(seconds=2, answers={q: lambda s: "0.1" if s < 1 else "0.2"})
            self.assertFalse(r["valid"], q)
            self.assertEqual(r["view_changed"], [f"{q} 0.1 -> 0.2"])

    def test_a_lost_link_ends_the_run_with_its_part_written(self):
        with tempfile.TemporaryDirectory(prefix="flk2-") as d:
            out, err = StringIO(), StringIO()
            clock = Clock()
            scope = Scope(clock, drop_at=2.5)
            with patch.object(fm, "Link", lambda *a, **k: scope), patch.object(fm.time, "monotonic", clock.read), \
                    patch.object(fm.time, "sleep", clock.sleep), redirect_stdout(out), redirect_stderr(err):
                scope.close = lambda: None
                status = fm.main(["--host", "scope", "--seconds", "10", "--out", str(Path(d, "r.json"))])
            r = json.loads(Path(d, "r.json").read_text())
        self.assertEqual(status, fm.FAILED, "not 1, the code of a changed view")
        self.assertFalse(r["valid"])
        self.assertIn("LinkError", r["failure"])
        self.assertIn("the run failed", err.getvalue())
        self.assertGreater(r["figures"]["steps"], 60, "the part before the drop")

    def test_a_steady_trace_is_steady(self):
        f = shots([picture()] * 6)
        self.assertEqual((f["shot_light_cv"], f["shot_px_cv"], f["shot_drop_share"]), (0, 0, 0),
                         "a trace that stays lit is still the trace")
        self.assertEqual(f["shot_light_dev_max"], 0)

    def test_noise_scores_low_and_flicker_high(self):
        rnd = random.Random(3)
        noisy = [picture(row=rnd.choice((2, 3)), noise=[rnd.uniform(-0.05, 0.05) for _ in range(12)])
                 for _ in range(10)]
        flicker = [picture(level) for level in (1.0, 0.5, 1.0, 1.0, 0.5, 1.0, 0.5, 1.0, 1.0, 0.5)]
        n, f = shots(noisy), shots(flicker)
        self.assertLess(n["shot_light_cv"], 0.05)
        self.assertEqual(n["shot_drop_share"], 0)
        self.assertGreater(f["shot_light_cv"], 0.2)
        self.assertGreater(f["shot_light_cv"], 5 * n["shot_light_cv"])
        self.assertGreater(f["shot_bright_cv"], 0.2)
        self.assertGreater(f["shot_light_dev_max"], 0.4, "a picture half as bright")
        self.assertEqual(f["shot_px_cv"], 0, "the same pixels, only dimmer: the count alone does not see it")
        blank = shots([picture(), picture(trace=()), picture(), picture()])
        self.assertEqual(blank["shot_drop_share"], 0.25)

    def test_only_the_colour_of_a_channel_shown_counts(self):
        self.assertEqual(lit(fm.trace_values(picture(trace=()), SMALL, (1,))), 0,
                         "grid, badges in other colours and CH2's colour with CH2 off are not trace")
        self.assertEqual(lit(fm.trace_values(picture(trace=()), SMALL, (1, 2))), 1, "the teal badge, CH2 on")
        self.assertEqual(lit(fm.trace_values(picture(), SMALL, (1,))), 8)
        self.assertEqual(lit(fm.trace_values(picture(0.15), SMALL, (1,))), 8, "a dim trace pixel counts")
        self.assertEqual(fm.trace_values(picture(), SMALL, ()), bytes(72), "no channel shown")
        self.assertEqual(lit(fm.trace_values(picture(), (0, 0, 12, 3), (1,))), 0, "outside the area")

    def test_the_area_follows_the_layout_of_the_ui(self):
        def number(path, pattern):
            m = re.search(pattern, (ROOT / path).read_text())
            self.assertIsNotNone(m, f"{pattern} in {path}: the screenshot area needs it again")
            return int(m[1])
        self.assertEqual(fm.PANEL_W, number("ui/src/layout.rs", r"pub const PANEL_W: i32 = (\d+);"))
        self.assertEqual(fm.PANEL_H, number("ui/src/layout.rs", r"pub const PANEL_H: i32 = (\d+);"))
        self.assertEqual(fm.TOP_H, number("ui/src/layout.rs", r"METRICS: Metrics = Metrics \{ top_h: (\d+)"))
        self.assertEqual(fm.BOTTOM_H, number("ui/src/layout.rs", r"METRICS: Metrics = Metrics \{.*bottom_h: (\d+)"))
        self.assertEqual(fm.MARK_W, number("ui/src/ui.rs", r"const MARK_W: i32 = (\d+);"))
        self.assertEqual(fm.GROUND_TIP, number("ui/src/ui/render_marks.rs", r"\(a\.x \+ (\d+), y\)"))
        self.assertEqual(number("ui/src/ui/plot_layout.rs", r"self\.plot_bottom\(\) - (\d+) - self\.plot_top\(\)"), 2)
        self.assertIn("/ 8 * 8", (ROOT / "ui/src/ui/plot_layout.rs").read_text())
        self.assertEqual(fm.AREA, (25, 40, 949, 480))

    def test_the_marker_strips_are_left_out(self):
        w, h = fm.PANEL_W, fm.PANEL_H
        px = bytearray(bytes((14, 12, 12)) * (w * h))  # b, g, r of the dark plot

        def put(x, y, rgb):
            px[(y * w + x) * 3: (y * w + x) * 3 + 3] = bytes(reversed(rgb))
        for x in range(2, 25):  # CH1's ground marker: its colour, while CH1 is on
            for y in range(192, 208):
                put(x, y, YELLOW)
        for x in range(w - fm.MARK_W + 2, w - fm.MARK_W + 24):  # the trigger level marker and its value
            put(x, 300, YELLOW)
        for x in range(100, 900):  # the trace
            put(x, 250, YELLOW)
        rows = b"".join(bytes(px[(y * w) * 3:(y * w + w) * 3]) for y in reversed(range(h)))
        shot = b"BM" + struct.pack("<IHHI", 54 + len(rows), 0, 0, 54) + struct.pack("<IiiHH", 40, w, h, 1, 24) + \
            bytes(24) + rows
        self.assertEqual(lit(fm.trace_values(shot)), 800, "only the trace")
        self.assertGreater(lit(fm.trace_values(shot, (0, fm.TOP_H, w, fm.PLOT_H))), 800, "the whole plot: the markers")

    def test_a_bad_screenshot_is_left_out_not_the_run(self):
        r, scope = run(seconds=6, shots=1, pictures=[picture(), b"not a picture", picture(0.5)])
        self.assertTrue(r["valid"])
        self.assertEqual(len(r["shot_errors"]), 2, "every second shot of six")
        self.assertIn("not a BMP", r["shot_errors"][0])
        self.assertGreater(r["figures"]["shot_light_cv"], 0.2)
        self.assertIn("unusable", fm.summary(r))
        r, _ = run(seconds=3, shots=1, area=(0, 0, 1024, 480))
        self.assertTrue(r["valid"])
        self.assertIn("outside the 12 x 6 picture", r["shot_errors"][0])
        self.assertIsNone(r["figures"]["shot_light_cv"])

    def test_screenshots_are_not_on_a_fixed_grid(self):
        r, scope = run(seconds=12, shots=1)
        steps = [b - a for a, b in zip(scope.shot_at, scope.shot_at[1:])]
        self.assertGreater(len({round(x, 3) for x in steps}), 2, "a random delay before each shot")
        self.assertTrue(all(abs(x - 1.0) <= fm.SHOT_JITTER + 0.011 for x in steps), "a second apart, give or take")
        self.assertEqual(round(r["figures"]["shot_ms_max"]), 200, "the time the screenshot query took")

    def test_the_last_run_state_is_read_before_the_closing_view(self):
        _, scope = run(seconds=2)
        last_state = max(i for i, q in enumerate(scope.sent) if q == fm.STATE)
        last_view = max(i for i, q in enumerate(scope.sent) if q == ":TIM:SCAL?")
        self.assertLess(last_state, last_view)

    def test_compare_takes_runs_of_each_side(self):
        a = [run(seconds=3, kind=lambda n: "new" if n % 2 else "no_batch")[0] for _ in range(3)]
        b = [run(seconds=3)[0] for _ in range(3)]
        for x in a:
            x["label"] = "main"
        table, warn = fm.compare(a, b)
        self.assertEqual(warn, [])
        self.assertRegex(table, r"\| new \| 4\d\.\d% \| 100\.0% \| 2\.0\dx \|", "three equal runs: no spread")
        a[0]["figures"]["fps_mean"] = 30.0
        table, _ = fm.compare(a, b)
        self.assertIn("| fps | 32.5 (30.0 to 32.5) |", table)
        b[1]["poll"] = 0.05
        with tempfile.TemporaryDirectory(prefix="flk2-") as d:
            paths = []
            for i, x in enumerate(a + b):
                paths.append(str(Path(d, f"{i}.json")))
                Path(paths[-1]).write_text(json.dumps(x))
            out, err = StringIO(), StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                status = fm.main(["--compare"] + paths[:3] + ["--against"] + paths[3:])
            self.assertEqual(status, 2, "a different poll is not comparable")
            self.assertIn("poll differs", err.getvalue())
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
                self.assertEqual(fm.main(["--compare", paths[0], paths[3]]), 0, "one run a side")


def gated(**figures):
    """A valid run whose gate figures pass, `figures` changed."""
    f = {"ontime_pictures": 300, "ontime_records_cv": 0.0, "records_min_ratio": 1.0, "late_share": 0.0}
    f.update(figures)
    view = {":DISP:TYPE?": "DOTS", ":DISP:GRAD:TIME?": "MIN", ":TRIG:SWE?": "AUTO"}
    return {"valid": True, "figures": f, "view": view}


def answer(on_time=(), late=(), before=()):
    """A PICTures answer after the pictures with `before` records, then `on_time` and `late` ones (each a number of
    records): the fields from the sums, as the scope counts them."""
    scope = Scope(Clock(), records=lambda n: (0, True))
    scope.held = [(x, True) for x in before] + [(x, True) for x in on_time] + [(x, False) for x in late]
    scope.n["new"] = len(scope.held)
    return ",".join(str(scope.n[k]) for k in fm.CLASSES) + ",0,9.9E37,9.9E37," + ",".join(map(str, scope.sums()))


class RecordsTest(unittest.TestCase):
    def test_the_answer_gives_the_records_by_name(self):
        p = fm.parse_pictures(answer(on_time=[10, 20], late=[40]))
        self.assertEqual((p["pictures"], p["records"], p["records_squared"]), (3, 70, 2100))
        self.assertEqual((p["min"], p["median"], p["max"], p["held_short"]), (10, 20, 40, 0))
        self.assertEqual((p["on_time_pictures"], p["on_time_records"], p["on_time_records_squared"]), (2, 30, 500))
        self.assertNotIn("on_time_pictures", fm.parse_pictures(PICTURES), "a build before them: no field, not 0")
        self.assertNotIn("on_time_pictures", fm.parse_pictures(PICTURES + ",1,2,3,4,5,6,7"))

    def test_the_spread_is_over_the_pictures_on_time_between_the_first_answer_and_the_last(self):
        m = fm.Meter(0.0, fm.parse_pictures(answer(before=[100, 100])))
        # 4 pictures on time of 100 +- 1 records, and a late one of 200 that is left out of the spread
        m.pictures(1.0, fm.parse_pictures(answer(before=[100, 100], on_time=[99, 101, 99, 101], late=[200])))
        f = m.figures()
        self.assertEqual((f["ontime_pictures"], f["ontime_records_mean"]), (4, 100.0))
        self.assertAlmostEqual(f["ontime_records_cv"], 0.01)
        self.assertEqual((f["records_min"], f["records_median"]), (99, 100), "the last 256, late ones included")
        self.assertAlmostEqual(f["records_min_ratio"], 0.99)

    def test_without_the_fields_every_figure_is_absent_not_zero(self):
        m = fm.Meter(0.0, fm.parse_pictures(PICTURES))
        m.pictures(1.0, fm.parse_pictures(PICTURES))
        f = m.figures()
        for k in ("ontime_pictures", "ontime_records_mean", "ontime_records_cv", "records_min_ratio"):
            self.assertTrue(fm.math.isnan(f[k]), k)

    def test_sums_that_go_back_end_the_run_like_counters_that_do(self):
        first = fm.parse_pictures(answer(on_time=[10, 10]))
        m = fm.Meter(0.0, first)
        for key in fm.SUMS:
            with self.subTest(key), self.assertRaisesRegex(ValueError, "sums of records went back"):
                m.pictures(1.0, dict(first, **{key: first[key] - 1}))

    def test_a_run_gives_the_figures_from_the_scope(self):
        r, _ = run(seconds=12, records=lambda n: (50 + n % 2, n % 100 != 99))
        f = r["figures"]
        self.assertGreater(f["ontime_pictures"], 300)
        self.assertAlmostEqual(f["ontime_records_mean"], 50.5, delta=0.1)
        self.assertLess(f["ontime_records_cv"], 0.011)
        self.assertAlmostEqual(f["records_min_ratio"], 50 / 51)


class GateTest(unittest.TestCase):
    def test_each_threshold_at_its_boundary(self):
        for key, ok, bad in (("ontime_records_cv", 0.0099, 0.01), ("records_min_ratio", 0.9, 0.8999),
                             ("late_share", 0.0099, 0.01)):
            self.assertEqual(fm.gate(gated(**{key: ok})), [], f"{key} {ok} passes")
            why = fm.gate(gated(**{key: bad}))
            self.assertEqual(len(why), 1, key)
            self.assertIn(next(label for k, label, _, _ in fm.GATE if k == key), why[0])
        self.assertEqual(fm.gate(gated(ontime_pictures=256)), [])
        self.assertEqual(len(fm.gate(gated(ontime_pictures=255))), 1)

    def test_a_build_without_the_on_time_fields_fails_and_says_why(self):
        r, _ = run(seconds=3)
        why = fm.gate(r)
        self.assertEqual(len(why), 1)
        self.assertIn("no on-time counters", why[0])
        self.assertIn("fields 16 to 18", why[0])

    def test_a_short_run_does_not_judge_the_spread(self):
        why = fm.gate(gated(ontime_pictures=40, ontime_records_cv=0.5, records_min_ratio=0.1))
        self.assertEqual(len(why), 1, "too few pictures: one reason, not a spread over a handful")
        self.assertIn("only 40 pictures on time, fewer than 256", why[0])
        why = fm.gate(gated(ontime_pictures=40, late_share=0.5))
        self.assertEqual(len(why), 2, "the late steps are judged all the same")

    def test_an_invalid_or_failed_run_fails_and_says_why(self):
        r, _ = run(seconds=3, stop_at=1.5, records=lambda n: (50, True))
        self.assertIn("the run is invalid: run state Run -> Stop at 2 s", fm.gate(r))
        why = fm.gate(dict(gated(), valid=False, failure="LinkError: closed"))
        self.assertEqual(why, ["the run failed (LinkError: closed)", "the run is invalid"])

    def test_the_gate_judges_records_not_screenshot_pixels(self):
        # pixels that flicker do not fail it (no --shots needed), records that vary do
        r, _ = run(seconds=12, records=lambda n: (50, True))
        self.assertEqual(fm.gate(r), [])
        r, _ = run(seconds=12, records=lambda n: (45 + 10 * (n % 2), True))
        why = fm.gate(r)
        self.assertTrue(any("SD of records per on-time picture" in w for w in why), why)
        self.assertTrue(any("fewest records / median" in w for w in why), why)

    def test_a_late_picture_is_not_in_the_spread_but_in_the_minimum_and_median(self):
        # one new picture in 100 holds the records of two batches and is late: out of the SD, so the gate passes
        r, _ = run(seconds=12, records=lambda n: (100, False) if n % 100 == 99 else (50, True))
        self.assertEqual(r["figures"]["ontime_records_cv"], 0.0)
        self.assertEqual(fm.gate(r), [])
        # the same picture counted on time would be a spread of 5 % and fail
        r, _ = run(seconds=12, records=lambda n: (100 if n % 20 == 19 else 50, True))
        self.assertGreater(r["figures"]["ontime_records_cv"], 0.01)
        self.assertNotEqual(fm.gate(r), [])

    def test_the_verdict_names_the_view(self):
        r = gated()
        self.assertEqual(fm.verdict(r, []), "flicker gate PASS [display DOTS, persistence MIN, sweep AUTO]")
        self.assertEqual(fm.verdict(r, ["a", "b"]),
                         "flicker gate FAIL: a; b [display DOTS, persistence MIN, sweep AUTO]")

    def main(self, *args, **kw):
        clock = Clock()
        scope = Scope(clock, **kw)
        scope.close = lambda: None
        out = StringIO()
        with patch.object(fm, "Link", lambda *a, **k: scope), patch.object(fm.time, "monotonic", clock.read), \
                patch.object(fm.time, "sleep", clock.sleep), redirect_stdout(out), redirect_stderr(StringIO()):
            status = fm.main(["--host", "scope", "--seconds", "12", "--area", "0,0,12,6", *args])
        return status, out.getvalue()

    def test_the_flag_adds_a_verdict_and_its_exit_code(self):
        steady = dict(records=lambda n: (50, True), answers={":DISP:TYPE?": lambda s: "AUTO"})
        status, out = self.main(**steady)
        self.assertEqual((status, out.count("\n")), (0, 1), "without --gate: the summary line only, exit 0")
        self.assertNotIn("gate", out)
        status, out = self.main("--gate")
        self.assertEqual(status, fm.GATE_FAILED, "a build without the on-time fields fails the gate")
        self.assertIn("flicker gate FAIL: no on-time counters", out)
        status, out = self.main("--gate", **steady)
        self.assertEqual((status, out.splitlines()[-1]),
                         (0, "flicker gate PASS [display AUTO, persistence 0, sweep 0]"))
        status, out = self.main("--gate", records=lambda n: (45 + 10 * (n % 2), True))
        self.assertEqual(status, fm.GATE_FAILED)
        self.assertIn("SD of records per on-time picture", out.splitlines()[-1])
        status, out = self.main("--gate", kind=lambda n: "late" if n % 50 == 0 else "new", records=lambda n: (50, True))
        self.assertEqual(status, fm.GATE_FAILED)
        self.assertIn("late steps 0.0", out.splitlines()[-1])
        status, out = self.main("--gate", stop_at=1.5, **steady)
        self.assertEqual(status, 1, "an invalid run keeps its exit code")
        self.assertIn("flicker gate FAIL: the run is invalid", out)


if __name__ == "__main__":
    unittest.main()
