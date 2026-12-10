#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""flicker-meter.py: how steadily a running OOS delivers its pictures, from SCPI queries only, comparable between
builds.

  tools/flicker-meter.py --host <ip> --label main --out main-1.json      60 s of the view on the screen
  tools/flicker-meter.py --host <ip> --shots 1 --out a.json              and a screenshot every second
  tools/flicker-meter.py --compare a.json b.json                         the figures of two runs and b / a
  tools/flicker-meter.py --compare main-*.json --against fix-*.json      several runs a side: medians and spread

It only asks: `:SYSTem:PIPeline:PICTures?` every `--poll` seconds (what each step of the screen showed: a new picture,
a kept one, late or with no batch, or a blank one), `:SYSTem:STATe?` once a second (run state, fps, step, render and
present times), `*IDN?` and the queries of `view_queries` at the start and the end, and with `--shots`
`:DISPlay:DATA?`. It sets nothing: the view is set by hand before the run, and a run whose view or run state changed
meanwhile is marked invalid. One summary line per run, the run as JSON with `--out` (docs/device-testing.md, "Picture
steadiness"). Exit 0: a valid run; 1: the view or the run state changed; 2: --compare found runs that cannot be
compared; 3: the run failed (link lost, the program started again), the part measured is written as invalid; 4: with
--gate, a valid run that does not pass the steadiness gate (GATE): the spread and the fewest of the records a picture
holds, from the sums at the end of `PICTures?`, and the late steps; the verdict line names the view it judged.
"""
import argparse
import importlib.util
import json
import math
import random
import re
import statistics
import struct
import sys
import time
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))
from oosclient import Link, LinkError, NoBlock  # noqa: E402

_spec = importlib.util.spec_from_file_location("device_bench", TOOLS / "device-bench.py")
bench = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bench)

PICTURES = ":SYST:PIP:PICT?"
STATE = ":SYST:STAT?"
SHOT = ":DISP:DATA?"
FAILED = 3
# the counters of a PICTures answer, in its order, and the kind of picture each one is
CLASSES = ("new", "late", "no_batch", "blank", "unknown")
KIND = {"new": "new", "late": "kept", "no_batch": "kept", "blank": "blank", "unknown": "unknown"}
RUN_STATE = re.compile(r"\brun (\w+) status (\w+)")
# a screenshot pixel is a trace's when it has the colour of a channel shown: the trace is drawn in its channel's colour
# with an alpha from its density over the dark plot (ui/src/ui/render.rs, trace_lut), so its colour divided by its
# brightest component stays the channel's. The colours of CH1..CH4 (PALETTE of ui/src/ui.rs), the tolerance of each
# component of that ratio, and the brightness below which a pixel is background. Assumed from the code, not checked on
# a screenshot of a unit; with colour grading (the heat palette) no pixel counts.
CH_COLOURS = ((0xf0, 0xe4, 0x42), (0x2e, 0xc4, 0xa0), (0xe0, 0x8c, 0xc0), (0x56, 0xb4, 0xe9))
TOLERANCE = 0.2
DARK = 16
# the plot of the default layout (no measurement rows, menu, side strip or logic analyser), as ui/src/ui/plot_layout.rs
# places it on the panel: between the top bar and the bottom bar less 2 px, in whole eighths (8 divisions); and the
# marker strips at its edges, which hold a channel's colour while the channel is on: the ground markers at the left
# reach to x + GROUND_TIP, the trigger level marker sits in the last MARK_W px at the right with its value text to the
# left of it. tools/tests/test_flicker_meter.py reads these numbers from ui/src and fails when one differs.
PANEL_W, PANEL_H = 1024, 600  # ui/src/layout.rs
TOP_H, BOTTOM_H = 40, 74  # METRICS of ui/src/layout.rs
MARK_W = 26  # ui/src/ui.rs
GROUND_TIP = 24  # the ground marker's triangle ends at a.x + 24 (draw_markers, ui/src/ui/render_marks.rs)
PLOT_H = (PANEL_H - BOTTOM_H - 2 - TOP_H) // 8 * 8
LEFT_STRIP, RIGHT_STRIP = GROUND_TIP + 1, MARK_W + 24
# x, y, width, height of the screenshot the trace is counted in; assumed from the code, not checked on a unit
AREA = (LEFT_STRIP, TOP_H, PANEL_W - LEFT_STRIP - RIGHT_STRIP, PLOT_H)
ONE = bytes([0] + [1] * 255)  # bytes.translate: a pixel's value to 0 or 1
SHOT_JITTER = 0.04  # a random delay up to this before each screenshot: shots a second apart never lock to the steps
GATE_FAILED = 4
# the sums of a PICTures answer after the latency, in their order from the ninth field (docs/scpi.md): over the new
# pictures under minimum persistence, since the start (pictures, records, records squared), the records of the last 256
# of them (min, median, max), a field kept at 0, and the same three sums over those that were on time
RECORDS = ("pictures", "records", "records_squared", "min", "median", "max", "held_short", "on_time_pictures",
           "on_time_records", "on_time_records_squared")
SUMS = ("pictures", "records", "records_squared", "on_time_pictures", "on_time_records", "on_time_records_squared")
# the steadiness gate of --gate, as the maintainer set it: the spread (standard deviation over the mean) of the records
# a picture holds, over the pictures that were on time, is below 1 %; the fewest records of a picture are at least 0.9
# of the median; fewer than 1 % of the steps are late. (figure, label, limit, passes)
GATE = (("ontime_records_cv", "SD of records per on-time picture", 0.01, lambda v: v < 0.01),
        ("records_min_ratio", "fewest records / median", 0.9, lambda v: v >= 0.9),
        ("late_share", "late steps", 0.01, lambda v: v < 0.01))
# the answer's minimum and median are of the last 256 new pictures, the late ones too (a late picture holds the records
# of two batches, so it cannot pull the minimum down); a run with fewer new pictures than that has some of them from
# before it, so the gate wants at least this many on time, which is also what its spread is judged over
GATE_PICTURES = 256
# the figures of a run, as the summary line and --compare show them: (key, label, format)
FIGURES = [("flip_share", "flips", "{:.1%}"), ("new_share", "new", "{:.1%}"), ("late_share", "late", "{:.2%}"),
           ("ontime_pictures", "on-time pictures", "{:.0f}"), ("ontime_records_mean", "records/picture", "{:.1f}"),
           ("ontime_records_cv", "records SD", "{:.2%}"), ("records_min_ratio", "records min/median", "{:.3f}"),
           ("blank_per_min", "blank/min", "{:.1f}"), ("new_per_s", "new/s", "{:.2f}"),
           ("new_per_s_var", "new/s var", "{:.3f}"), ("new_gap_p95_ms", "gap p95 ms", "{:.0f}"),
           ("new_gap_max_ms", "gap max ms", "{:.0f}"), ("fps_mean", "fps", "{:.1f}"),
           ("step_p95_ms", "step p95 ms", "{:.1f}"), ("render_p95_ms", "render p95 ms", "{:.1f}"),
           ("present_p95_ms", "present p95 ms", "{:.2f}"), ("panel_p95_ms", "gpu panel p95 ms", "{:.1f}"),
           ("shot_light_cv", "light cv", "{:.3f}"), ("shot_light_dev_max", "light dev max", "{:.1%}"),
           ("shot_bright_cv", "bright cv", "{:.3f}"), ("shot_px_cv", "trace px cv", "{:.3f}"),
           ("shot_drop_share", "shot drops", "{:.1%}"), ("shot_diff_mean", "shot diff", "{:.3f}"),
           ("shot_ms_max", "shot ms max", "{:.0f}"),
           ("shot_excluded_share", "shot polls", "{:.1%}"), ("ambiguous_share", "ambiguous", "{:.1%}")]


def query(link, q):
    """Every command of the tool goes through here: a query, never a setting."""
    if not q.rstrip().endswith("?"):
        raise ValueError(f"flicker-meter sends queries only, not {q!r}")
    return link.query(q)


def view_queries(model):
    """What makes two runs the same view, all queries the model answers (a refused one would queue an error): per
    channel it has (DHO8x4/9x4: 4, DHO8x2/9x2: 2, a model not recognised: 2) the display, scale and offset, the edge
    trigger, the waveform brightness and colour grading (they set the light of the trace), the logic analyser only on
    a DHO900."""
    m = re.search(r"DHO([89])\d([24])", model.upper())
    channels = int(m[2]) if m else 2
    la = [":LA:STAT?"] if m and m[1] == "9" else []
    return ([":TIM:SCAL?", ":TIM:OFFS?", ":TIM:MODE?", ":TIM:DEL:ENAB?", ":TIM:DEL:SCAL?", ":TIM:DEL:OFFS?",
             ":ACQ:TYPE?", ":ACQ:MDEP?", ":TRIG:SWE?", ":TRIG:MODE?", ":TRIG:EDGE:SOUR?", ":TRIG:EDGE:LEV?",
             ":TRIG:EDGE:SLOP?", ":DISP:TYPE?", ":DISP:GRAD:TIME?", ":DISP:WBR?", ":DISP:COL?", ":SYST:GRAP?"] + la
            + [f":CHAN{c}:{k}?" for c in range(1, channels + 1) for k in ("DISP", "SCAL", "OFFS")])


def parse_pictures(text):
    """The counters of a `:SYSTem:PIPeline:PICTures?` answer: the five classes and the latency's count, then the sums
    and levels of the records (`RECORDS`) as far as the build answers them (a build before the on-time fields has
    fewer, one before the records none)."""
    p = text.strip().split(",")
    if len(p) < 6:
        raise ValueError(f"not a PICTures answer: {text!r}")
    out = {k: int(v) for k, v in zip(CLASSES, p)}
    out["latency_count"] = int(p[5])
    out.update({k: int(v) for k, v in zip(RECORDS, p[8:])})
    return out


def percentile(values, q):
    s = sorted(v for v in values if not math.isnan(v))
    return s[min(len(s) - 1, int(q * len(s)))] if s else math.nan


def bmp_pixels(bmp, area):
    """The rows of `area` (x, y, w, h) of a 24- or 32-bit BMP, top first, as (b, g, r) tuples; ValueError for a picture
    that is no such BMP or that `area` does not fit in."""
    try:
        offset, = struct.unpack_from("<I", bmp, 10)
        w, h, _, bpp = struct.unpack_from("<iiHH", bmp, 18)
    except struct.error:
        raise ValueError(f"not a BMP ({len(bmp)} bytes)")
    if bmp[:2] != b"BM" or bpp not in (24, 32):
        raise ValueError(f"not a BMP of 24 or 32 bits a pixel ({bmp[:2]!r}, {bpp} bits)")
    x, y, aw, ah = area
    if x < 0 or y < 0 or x + aw > w or y + ah > abs(h):
        raise ValueError(f"--area {x},{y},{aw},{ah} is outside the {w} x {abs(h)} picture")
    n, stride = bpp // 8, (w * bpp // 8 + 3) & ~3
    if offset + stride * abs(h) > len(bmp):
        raise ValueError(f"a BMP cut short ({len(bmp)} bytes)")
    for row in range(y, y + ah):
        at = offset + ((abs(h) - 1 - row) if h > 0 else row) * stride + x * n  # a positive height: bottom row first
        p = bmp[at: at + aw * n]
        yield zip(p[0::n], p[1::n], p[2::n])


def trace_values(bmp, area=AREA, channels=(1,)):
    """The trace in a screenshot: one byte a pixel of `area`, its brightness max(r, g, b) where its colour is that of
    one of `channels` (CH_COLOURS, TOLERANCE), else 0."""
    refs = [tuple(c / max(col) for c in col) for col in (CH_COLOURS[c - 1] for c in channels)]
    out = bytearray()
    for row in bmp_pixels(bmp, area):
        for b, g, r in row:
            v = max(r, g, b)
            if v >= DARK and any(abs(r / v - rr) <= TOLERANCE and abs(g / v - rg) <= TOLERANCE
                                 and abs(b / v - rb) <= TOLERANCE for rr, rg, rb in refs):
                out.append(v)
            else:
                out.append(0)
    return bytes(out)


class Shots:
    """The screenshots of a run, each reduced at once to its trace pixels and their light (the sum of their
    brightness); of the one before only its pixels are kept, for the share that changed."""

    def __init__(self, area=AREA, channels=(1,)):
        self.area, self.channels = area, channels
        self.px, self.light, self.diffs, self.ms, self.errors = [], [], [], [], []
        self.mask = None

    def add(self, bmp, seconds):
        """A screenshot and the time its query took; a picture that cannot be read is named and left out."""
        self.ms.append(seconds * 1e3)
        try:
            v = trace_values(bmp, self.area, self.channels)
        except ValueError as e:
            self.errors.append(str(e))
            return
        mask = int.from_bytes(v.translate(ONE), "little")
        if self.mask is not None:
            self.diffs.append((mask ^ self.mask).bit_count() / max(1, (mask | self.mask).bit_count()))
        self.mask = mask
        self.px.append(len(v) - v.count(0))
        self.light.append(sum(v))

    def figures(self):
        """light cv, light dev max (the largest distance of a shot's light from the median), bright cv (of the mean
        brightness a pixel), trace px cv, the share of shots with less than half the median pixels, the mean share of
        the trace pixels that differ between two shots in a row, and the longest screenshot query."""
        f = dict.fromkeys(("shot_light_cv", "shot_light_dev_max", "shot_bright_cv", "shot_px_cv", "shot_drop_share",
                           "shot_diff_mean"), math.nan)
        f["shot_ms_max"] = max(self.ms) if self.ms else math.nan
        px, light = self.px, self.light
        if len(px) < 2 or statistics.median(light) <= 0:
            return f
        bright = [lt / p for lt, p in zip(light, px) if p]
        med_light = statistics.median(light)
        f.update({"shot_light_cv": statistics.pstdev(light) / statistics.fmean(light),
                  "shot_light_dev_max": max(abs(v - med_light) for v in light) / med_light,
                  "shot_bright_cv": statistics.pstdev(bright) / statistics.fmean(bright) if len(bright) > 1
                  else math.nan,
                  "shot_px_cv": statistics.pstdev(px) / statistics.fmean(px),
                  "shot_drop_share": sum(p < statistics.median(px) / 2 for p in px) / len(px),
                  "shot_diff_mean": statistics.fmean(self.diffs) if self.diffs else math.nan})
        return f


class Meter:
    """The figures of a run, from the answers fed in the order they came, each with the time it was read."""

    def __init__(self, t, pictures):
        self.t0, self.t_last, self.first, self.last = t, t, pictures, pictures
        self.seconds = []  # per whole second since the start: the steps of each class
        self.steps = dict.fromkeys(CLASSES, 0)
        self.flips = self.ambiguous = self.excluded = 0
        self.kind = None  # the kind of the last step, None while unknown
        self.last_new, self.gaps = None, []
        self.states = []

    def pictures(self, t, p, spanned=False):
        """One poll's answer `p` at `t`; `spanned`: a screenshot was read since the poll before, when no poll was
        made. Its steps count in the classes, not in the flips and gaps, whose order and times it does not show."""
        d = {k: p[k] - self.last[k] for k in CLASSES}
        if any(v < 0 for v in d.values()):
            raise ValueError("the PICTures counters went back: the program started again")
        if any(p[k] < self.last[k] for k in SUMS if k in p and k in self.last):
            raise ValueError("the PICTures sums of records went back: the program started again")
        sec = int(t - self.t0)
        while len(self.seconds) <= sec:
            self.seconds.append(dict.fromkeys(CLASSES, 0))
        for k in CLASSES:
            self.seconds[sec][k] += d[k]
            self.steps[k] += d[k]
        kinds = {KIND[k] for k in CLASSES if d[k]}
        if spanned:
            self.excluded += sum(d.values())
            self.kind = self.last_new = None
        elif len(kinds) == 1:
            k, = kinds
            self.flips += self.kind is not None and k != self.kind
            self.kind = k
        elif kinds:
            # several kinds in one poll: their order is unknown, so count the fewest flips they need
            self.ambiguous += sum(d.values())
            self.flips += len(kinds) - (self.kind is None or self.kind in kinds)
            self.kind = None
        if d["new"] and not spanned:
            if self.last_new is not None:
                self.gaps.append(t - self.last_new)
            # more new pictures in one poll came at most a poll apart
            self.gaps += [t - self.t_last] * (d["new"] - 1)
            self.last_new = t
        self.last, self.t_last = p, t

    def state(self, s):
        self.states.append(s)

    def records(self):
        """The records of the new pictures between the first answer and the last: how many were on time, their mean and
        their spread (standard deviation over the mean, from the sums of records and of their squares), and the fewest
        and the median records of the last 256 pictures of the last answer, late ones included, with their ratio. A
        figure is NaN where the answers lack the fields, or no picture was on time."""
        f = dict.fromkeys(("ontime_pictures", "ontime_records_mean", "ontime_records_cv", "records_min",
                           "records_median", "records_min_ratio"), math.nan)
        a, b = self.first, self.last
        if any(k not in a or k not in b for k in RECORDS):
            return f
        n = b["on_time_pictures"] - a["on_time_pictures"]
        f["ontime_pictures"] = n
        if n > 0:
            mean = (b["on_time_records"] - a["on_time_records"]) / n
            var = max((b["on_time_records_squared"] - a["on_time_records_squared"]) / n - mean * mean, 0.0)
            f["ontime_records_mean"] = mean
            f["ontime_records_cv"] = math.sqrt(var) / mean if mean > 0 else math.nan
        f["records_min"], f["records_median"] = b["min"], b["median"]
        f["records_min_ratio"] = b["min"] / b["median"] if b["median"] else math.nan
        return f

    def figures(self):
        total = sum(self.steps.values())
        seen = total - self.excluded  # the steps whose order the polls show
        minutes = max(self.t_last - self.t0, 1e-9) / 60
        whole = [s["new"] for s in self.seconds[:int(self.t_last - self.t0)]]
        share = (lambda n, of=total: n / of if of else math.nan)  # noqa: E731
        f = {"steps": total, "flip_share": share(self.flips, seen), "new_share": share(self.steps["new"]),
             "late_share": share(self.steps["late"]), "blank_per_min": self.steps["blank"] / minutes,
             "unknown_share": share(self.steps["unknown"]), "ambiguous_share": share(self.ambiguous, seen),
             "shot_excluded_share": share(self.excluded) if self.excluded else math.nan,
             "new_per_s": statistics.fmean(whole) if whole else math.nan,
             "new_per_s_var": statistics.pvariance(whole) if len(whole) > 1 else math.nan,
             "new_gap_p95_ms": percentile(self.gaps, 0.95) * 1e3,
             "new_gap_max_ms": max(self.gaps) * 1e3 if self.gaps else math.nan}
        f.update(self.records())
        fps = [s["fps"] for s in self.states if not math.isnan(s["fps"])]
        f["fps_mean"] = statistics.fmean(fps) if fps else math.nan
        for k in ("step", "render", "present", "panel"):
            f[f"{k}_p95_ms"] = percentile([s[k] for s in self.states], 0.95)
        return f


def run(link, seconds=60.0, poll=0.01, shots=0.0, area=AREA, clock=None, sleep=None, rng=None):
    """One run on the view the screen shows; the result as a dict, for the JSON file. A lost link or counters that went
    back end it early: the part measured, invalid, with `failure`."""
    clock, sleep, rng = clock or time.monotonic, sleep or time.sleep, rng or random.Random()
    build = bench.build_of(link)
    queries = view_queries(build["model"])
    view = {q: query(link, q) for q in queries}
    channels = [c for c in range(1, 5) if view.get(f":CHAN{c}:DISP?", "0").strip() in ("1", "ON")]
    shot = Shots(area, channels)
    t0 = clock()
    meter = Meter(t0, parse_pictures(query(link, PICTURES)))
    first = RUN_STATE.search(query(link, STATE))
    runs = [(0.0, first[1] if first else "?")]  # the run state of every STATe answer, with its time into the run
    failure, after = None, view
    try:
        next_state, spanned = t0 + 1, False
        base = t0 + shots if shots > 0 else math.inf
        due = base + rng.uniform(0, SHOT_JITTER)
        while (t := clock()) < t0 + seconds:
            meter.pictures(t, parse_pictures(query(link, PICTURES)), spanned)
            spanned = False
            if t >= next_state:
                text = query(link, STATE)
                meter.state(bench.parse_state(text))
                m = RUN_STATE.search(text)
                runs.append((t - t0, m[1] if m else "?"))
                next_state += 1
            if t >= due:
                asked = clock()
                try:
                    picture = link.block(SHOT)
                    shot.add(picture, clock() - asked)
                except NoBlock as e:
                    shot.errors.append(f"a line, not a picture: {e}"[:200])
                spanned, base = True, base + shots
                due = base + rng.uniform(0, SHOT_JITTER)
            sleep(poll)
        # the run state first, then the view: a Stop at the very end is still seen
        m = RUN_STATE.search(query(link, STATE))
        runs.append((clock() - t0, m[1] if m else "?"))
        after = {q: query(link, q) for q in queries}
    except (LinkError, OSError, ValueError) as e:
        failure = f"{type(e).__name__}: {e}"
    changed = [f"{q} {view[q]} -> {after[q]}" for q in queries if view[q] != after[q]]
    changed += [f"run state {runs[0][1]} -> {r} at {t:.0f} s" for t, r in runs if r != runs[0][1]][:1]
    figures = dict(meter.figures(), **shot.figures())
    figures = {k: None if isinstance(v, float) and math.isnan(v) else v for k, v in figures.items()}
    result = {"tool": "flicker-meter", "model": build["model"], "version": build["version"], "view": view,
              "run": runs[0][1], "status": first[2] if first else "?", "seconds": seconds, "poll": poll,
              "shots": shots, "area": list(area), "channels": channels,
              "shots_used": len(shot.px), "valid": not changed and not failure, "figures": figures,
              "per_second": meter.seconds,
              "states": [{k: None if math.isnan(s[k]) else s[k] for k in ("fps", "step", "render", "present", "panel")}
                         for s in meter.states]}
    if shot.errors:
        result["shot_errors"] = shot.errors
    if changed:
        result["view_changed"] = changed
    if failure:
        result["failure"] = failure
    return result


def fmt(key, value):
    form = next(f for k, _, f in FIGURES if k == key)
    return "-" if value is None else form.format(value)


def summary(r):
    """The run in one line, the figures that compare builds."""
    f = r["figures"]
    head = f"flicker {r.get('label', 'run')} {r['model']} {r['version']} {r['seconds']:.0f} s {f['steps']} steps"
    note = ""
    if "failure" in r:
        note += f" FAILED: {r['failure']}"
    if r.get("view_changed"):
        note += " INVALID: " + "; ".join(r["view_changed"])
    if r["run"].upper() != "RUN":
        note += f" (run state {r['run']}: every step keeps its picture)"
    if r.get("shot_errors"):
        note += f" ({len(r['shot_errors'])} screenshots unusable: {r['shot_errors'][0]})"
    shown = [(k, label) for k, label, _ in FIGURES if not k.startswith("shot_") or f.get(k) is not None]
    return head + ": " + " ".join(f"{label} {fmt(k, f.get(k))}" for k, label in shown) + note


def gate(r):
    """Why the run `r` fails the steadiness gate (GATE): an empty list when it passes. A run that failed or is invalid,
    a build that does not answer the on-time fields, a run with fewer than GATE_PICTURES pictures on time and a figure
    the run does not have fail it, each named."""
    why = []
    if "failure" in r:
        why.append(f"the run failed ({r['failure']})")
    if not r.get("valid"):
        why.append("the run is invalid" + (": " + "; ".join(r["view_changed"]) if r.get("view_changed") else ""))
    f = r.get("figures", {})
    pictures = f.get("ontime_pictures")
    judged = GATE
    if pictures is None:
        why.append("no on-time counters: the build answers :SYSTem:PIPeline:PICTures? without fields 16 to 18")
        judged = GATE[2:]
    elif pictures < GATE_PICTURES:
        why.append(f"only {pictures:.0f} pictures on time, fewer than {GATE_PICTURES}: the run is too short, or the "
                   "display does not grade with minimum persistence")
        judged = GATE[2:]
    for key, label, limit, passes in judged:
        v = f.get(key)
        if v is None:
            why.append(f"{label}: no figure")
        elif not passes(v):
            why.append(f"{label} {v:.4f}, limit {limit}")
    return why


def view_of(r):
    """The view a run judged, as words: the waveform type, the persistence and the sweep it ran in."""
    v = r.get("view", {})
    return ", ".join(f"{name} {v.get(q, '?').strip()}" for name, q in (
        ("display", ":DISP:TYPE?"), ("persistence", ":DISP:GRAD:TIME?"), ("sweep", ":TRIG:SWE?")))


def verdict(r, why):
    """The gate's line: PASS, or FAIL with every reason, and the view it is for (the gate holds in Dots On and in Auto:
    each is a run of its own)."""
    return f"flicker gate {'PASS' if not why else 'FAIL: ' + '; '.join(why)} [{view_of(r)}]"


def spread(runs, key):
    """The median, lowest and highest of a figure over runs, None where no run has it."""
    v = [r["figures"].get(key) for r in runs]
    v = [x for x in v if x is not None]
    return (statistics.median(v), min(v), max(v)) if v else None


def compare(a, b):
    """The figures of the runs `a` and of the runs `b` side by side: the median of each side, its lowest and highest
    with more than one run, and b / a of the medians; and why they may not be comparable."""
    warn = [f"{x.get('label', 'run')}: invalid" for x in a + b if not x["valid"]]
    for k in ("model", "view", "poll", "shots", "area", "run"):
        values = [json.dumps(x.get(k), sort_keys=True) for x in a + b]
        if len(set(values)) > 1:
            warn.append(f"{k} differs: " + " / ".join(dict.fromkeys(values)))
    for side, name in ((a, "A"), (b, "B")):
        if len({x.get("version") for x in side}) > 1:
            warn.append(f"side {name} mixes builds")

    def cell(key, s):
        if s is None:
            return "-"
        return fmt(key, s[0]) + (f" ({fmt(key, s[1])} to {fmt(key, s[2])})" if s[1] != s[2] else "")

    la, lb = a[0].get("label", "a"), b[0].get("label", "b")
    rows = [f"| figure | {la} ({len(a)}) | {lb} ({len(b)}) | {lb} / {la} |", "|---|---|---|---|"]
    for k, label, _ in FIGURES:
        x, y = spread(a, k), spread(b, k)
        ratio = f"{y[0] / x[0]:.2f}x" if x and y and x[0] else "-"
        rows.append(f"| {label} | {cell(k, x)} | {cell(k, y)} | {ratio} |")
    return "\n".join(rows), warn


def area_arg(text):
    v = [int(x) for x in text.split(",")]
    if len(v) != 4 or v[2] <= 0 or v[3] <= 0:
        raise argparse.ArgumentTypeError("x,y,width,height in pixels")
    return tuple(v)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--host")
    ap.add_argument("--port", type=int, default=5555)
    ap.add_argument("--seconds", type=float, default=60.0)
    ap.add_argument("--poll", type=float, default=0.01, help="seconds between two PICTures queries")
    ap.add_argument("--shots", type=float, default=0.0, help="seconds between two screenshots, 0: none")
    ap.add_argument("--area", type=area_arg, default=AREA,
                    help="where the trace is counted: x,y,width,height (default: the plot without its marker strips)")
    ap.add_argument("--label", default="run")
    ap.add_argument("--gate", action="store_true",
                    help="judge the run against the steadiness gate (records per picture; run it once for each view, "
                         "Dots On and Auto); exit 4 when a valid run fails it")
    ap.add_argument("--out")
    ap.add_argument("--compare", nargs="+", metavar="A", help="runs of side A (two files without --against: A B)")
    ap.add_argument("--against", nargs="+", metavar="B", help="runs of side B")
    o = ap.parse_args(argv)
    if o.compare:
        if o.against:
            sides = (o.compare, o.against)
        elif len(o.compare) == 2:
            sides = ([o.compare[0]], [o.compare[1]])
        else:
            ap.error("--compare A B, or --compare A... --against B...")
        a, b = ([json.loads(Path(p).read_text()) for p in side] for side in sides)
        table, warn = compare(a, b)
        print(table)
        for w in warn:
            print(f"flicker-meter: not comparable: {w}", file=sys.stderr)
        return 2 if warn else 0
    if not o.host:
        ap.error("--host or --compare")
    if o.seconds < 2 or o.poll <= 0 or o.shots < 0 or (o.shots and o.shots < 1):
        ap.error("--seconds of at least 2, a positive --poll, --shots 0 or at least 1")
    try:
        link = Link(o.host, o.port, timeout=10.0, nodelay=True)
    except LinkError as e:
        print(f"flicker-meter: {e}", file=sys.stderr)
        return FAILED
    try:
        r = run(link, o.seconds, o.poll, o.shots, o.area)
    except (LinkError, OSError, ValueError) as e:
        # before the measurement started: nothing to write
        print(f"flicker-meter: {type(e).__name__}: {e}", file=sys.stderr)
        return FAILED
    finally:
        link.close()
    r["label"] = o.label
    print(summary(r))
    if o.out:
        Path(o.out).write_text(json.dumps(r, indent=1) + "\n")
    why = gate(r) if o.gate else []
    if o.gate:
        print(verdict(r, why))
    if "failure" in r:
        print(f"flicker-meter: the run failed ({r['failure']}); the part measured is marked invalid", file=sys.stderr)
        return FAILED
    if not r["valid"]:
        return 1
    return GATE_FAILED if why else 0


if __name__ == "__main__":
    sys.exit(main())
