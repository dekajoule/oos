#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""flicker-meter.py: how steadily a running OOS delivers its pictures, from SCPI queries only, comparable between
builds.

  tools/flicker-meter.py --host <ip> --label main --out main.json       60 s of the view on the screen
  tools/flicker-meter.py --host <ip> --seconds 120 --shots 2 --out a.json   and a screenshot every 2 s
  tools/flicker-meter.py --compare a.json b.json                         the figures of two runs and b / a

It only asks: `:SYSTem:PIPeline:PICTures?` every `--poll` seconds (what each step of the screen showed: a new picture,
a kept one, late or with no batch, or a blank one), `:SYSTem:STATe?` once a second (fps, step, render and present
times), `*IDN?` and the queries of `view_queries` at the start and the end, and with `--shots` `:DISPlay:DATA?`. It sets
nothing: the view is set by hand before the run, and a run whose view changed meanwhile is marked invalid. One summary
line per run, the run as JSON with `--out` (docs/device-testing.md, "Picture steadiness").
"""
import argparse
import importlib.util
import json
import math
import re
import statistics
import struct
import sys
import time
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))
from oosclient import Link  # noqa: E402

_spec = importlib.util.spec_from_file_location("device_bench", TOOLS / "device-bench.py")
bench = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bench)

PICTURES = ":SYST:PIP:PICT?"
STATE = ":SYST:STAT?"
SHOT = ":DISP:DATA?"
# the counters of a PICTures answer, in its order, and the kind of picture each one is
CLASSES = ("new", "late", "no_batch", "blank", "unknown")
KIND = {"new": "new", "late": "kept", "no_batch": "kept", "blank": "blank", "unknown": "unknown"}
RUN_STATE = re.compile(r"\brun (\w+) status (\w+)")
# a screenshot pixel is a trace's when its colour is far from grey (the frame of the screen is neutral, ADR 0007)
CHROMA = 64
# the figures of a run, as the summary line and --compare show them: (key, label, format)
FIGURES = [("flip_share", "flips", "{:.1%}"), ("new_share", "new", "{:.1%}"), ("late_share", "late", "{:.2%}"),
           ("blank_per_min", "blank/min", "{:.1f}"), ("new_per_s", "new/s", "{:.2f}"),
           ("new_per_s_var", "new/s var", "{:.3f}"), ("new_gap_p95_ms", "gap p95 ms", "{:.0f}"),
           ("new_gap_max_ms", "gap max ms", "{:.0f}"), ("fps_mean", "fps", "{:.1f}"),
           ("step_p95_ms", "step p95 ms", "{:.1f}"), ("render_p95_ms", "render p95 ms", "{:.1f}"),
           ("present_p95_ms", "present p95 ms", "{:.2f}"), ("panel_p95_ms", "gpu panel p95 ms", "{:.1f}"),
           ("shot_px_cv", "trace px cv", "{:.3f}"), ("shot_drop_share", "shot drops", "{:.1%}"),
           ("shot_diff_mean", "shot diff", "{:.3f}"), ("ambiguous_share", "ambiguous", "{:.1%}")]


def query(link, q):
    """Every command of the tool goes through here: a query, never a setting."""
    if not q.rstrip().endswith("?"):
        raise ValueError(f"flicker-meter sends queries only, not {q!r}")
    return link.query(q)


def view_queries(model):
    """What makes two runs the same view, all queries the model answers (a refused one would queue an error): the
    channels it has (DHO8x4/9x4: 4, DHO802: 2), the logic analyser only on a DHO900."""
    digits = [c for c in model if c.isdigit()]
    channels = int(digits[-1]) if digits and digits[-1] in "24" else 4
    return ([":TIM:SCAL?", ":TIM:MODE?", ":TIM:DEL:ENAB?", ":ACQ:TYPE?", ":ACQ:MDEP?", ":TRIG:SWE?", ":DISP:TYPE?",
             ":DISP:GRAD:TIME?", ":SYST:GRAP?"] + [":LA:STAT?"] * model.upper().startswith("DHO9")
            + [f":CHAN{c}:DISP?" for c in range(1, channels + 1)])


def parse_pictures(text):
    """The counters of a `:SYSTem:PIPeline:PICTures?` answer: the five classes and the latency's count."""
    p = text.strip().split(",")
    if len(p) < 6:
        raise ValueError(f"not a PICTures answer: {text!r}")
    out = {k: int(v) for k, v in zip(CLASSES, p)}
    out["latency_count"] = int(p[5])
    return out


def percentile(values, q):
    s = sorted(v for v in values if not math.isnan(v))
    return s[min(len(s) - 1, int(q * len(s)))] if s else math.nan


def trace_mask(bmp):
    """The pixels of a 24- or 32-bit BMP whose colour is far from grey, as an int with one bit per pixel."""
    offset, = struct.unpack_from("<I", bmp, 10)
    w, h, _, bpp = struct.unpack_from("<iiHH", bmp, 18)
    if bpp not in (24, 32):
        raise ValueError(f"a BMP of {bpp} bits a pixel")
    n, stride = bpp // 8, (w * bpp // 8 + 3) & ~3
    bits = bytearray()
    for y in range(abs(h)):
        row = bmp[offset + y * stride: offset + y * stride + w * n]
        bits += bytes(max(b, g, r) - min(b, g, r) >= CHROMA for b, g, r in zip(row[0::n], row[1::n], row[2::n]))
    return int.from_bytes(bits, "little")


class Meter:
    """The figures of a run, from the answers fed in the order they came, each with the time it was read."""

    def __init__(self, t, pictures):
        self.t0, self.t_last, self.last = t, t, pictures
        self.seconds = []  # per whole second since the start: the steps of each class
        self.steps = dict.fromkeys(CLASSES, 0)
        self.flips = self.ambiguous = 0
        self.kind = None  # the kind of the last step, None while unknown
        self.last_new, self.gaps = None, []
        self.states, self.masks = [], []

    def pictures(self, t, p):
        d = {k: p[k] - self.last[k] for k in CLASSES}
        if any(v < 0 for v in d.values()):
            raise ValueError("the PICTures counters went back: the program started again")
        sec = int(t - self.t0)
        while len(self.seconds) <= sec:
            self.seconds.append(dict.fromkeys(CLASSES, 0))
        for k in CLASSES:
            self.seconds[sec][k] += d[k]
            self.steps[k] += d[k]
        kinds = {KIND[k] for k in CLASSES if d[k]}
        if len(kinds) == 1:
            k, = kinds
            self.flips += self.kind is not None and k != self.kind
            self.kind = k
        elif kinds:
            # several kinds in one poll: their order is unknown, so count the fewest flips they need
            self.ambiguous += sum(d.values())
            self.flips += len(kinds) - (self.kind is None or self.kind in kinds)
            self.kind = None
        if d["new"]:
            if self.last_new is not None:
                self.gaps.append(t - self.last_new)
            # more new pictures in one poll came at most a poll apart
            self.gaps += [t - self.t_last] * (d["new"] - 1)
            self.last_new = t
        self.last, self.t_last = p, t

    def state(self, s):
        self.states.append(s)

    def shot(self, bmp):
        self.masks.append(trace_mask(bmp))

    def figures(self):
        total = sum(self.steps.values())
        minutes = max(self.t_last - self.t0, 1e-9) / 60
        whole = [s["new"] for s in self.seconds[:int(self.t_last - self.t0)]]
        share = (lambda n: n / total) if total else (lambda n: math.nan)  # noqa: E731
        f = {"steps": total, "flip_share": share(self.flips), "new_share": share(self.steps["new"]),
             "late_share": share(self.steps["late"]), "blank_per_min": self.steps["blank"] / minutes,
             "unknown_share": share(self.steps["unknown"]), "ambiguous_share": share(self.ambiguous),
             "new_per_s": statistics.fmean(whole) if whole else math.nan,
             "new_per_s_var": statistics.pvariance(whole) if len(whole) > 1 else math.nan,
             "new_gap_p95_ms": percentile(self.gaps, 0.95) * 1e3,
             "new_gap_max_ms": max(self.gaps) * 1e3 if self.gaps else math.nan}
        fps = [s["fps"] for s in self.states if not math.isnan(s["fps"])]
        f["fps_mean"] = statistics.fmean(fps) if fps else math.nan
        for k in ("step", "render", "present", "panel"):
            f[f"{k}_p95_ms"] = percentile([s[k] for s in self.states], 0.95)
        counts = [m.bit_count() for m in self.masks]
        if len(counts) > 1 and statistics.fmean(counts) > 0:
            med = statistics.median(counts)
            f["shot_px_cv"] = statistics.pstdev(counts) / statistics.fmean(counts)
            f["shot_drop_share"] = sum(c < med / 2 for c in counts) / len(counts)
            f["shot_diff_mean"] = statistics.fmean(
                (a ^ b).bit_count() / max(1, (a | b).bit_count()) for a, b in zip(self.masks, self.masks[1:]))
        else:
            f["shot_px_cv"] = f["shot_drop_share"] = f["shot_diff_mean"] = math.nan
        return f


def run(link, seconds=60.0, poll=0.01, shots=0.0, clock=time.monotonic, sleep=time.sleep):
    """One run on the view the screen shows; the result as a dict, for the JSON file."""
    build = bench.build_of(link)
    queries = view_queries(build["model"])
    view = {q: query(link, q) for q in queries}
    t0 = clock()
    meter = Meter(t0, parse_pictures(query(link, PICTURES)))
    run_state = RUN_STATE.search(query(link, STATE))
    next_state, next_shot = t0 + 1, (t0 + shots if shots > 0 else math.inf)
    while (t := clock()) < t0 + seconds:
        meter.pictures(t, parse_pictures(query(link, PICTURES)))
        if t >= next_state:
            meter.state(bench.parse_state(query(link, STATE)))
            next_state += 1
        if t >= next_shot:
            meter.shot(link.block(SHOT))
            next_shot += shots
        sleep(poll)
    after = {q: query(link, q) for q in queries}
    changed = [f"{q} {view[q]} -> {after[q]}" for q in queries if view[q] != after[q]]
    figures = {k: None if isinstance(v, float) and math.isnan(v) else v for k, v in meter.figures().items()}
    result = {"tool": "flicker-meter", "model": build["model"], "version": build["version"], "view": view,
              "run": run_state[1] if run_state else "?", "status": run_state[2] if run_state else "?",
              "seconds": seconds, "poll": poll, "shots": shots, "valid": not changed, "figures": figures,
              "per_second": meter.seconds,
              "states": [{k: None if math.isnan(s[k]) else s[k] for k in ("fps", "step", "render", "present", "panel")}
                         for s in meter.states]}
    if changed:
        result["view_changed"] = changed
    return result


def fmt(key, value):
    form = next(f for k, _, f in FIGURES if k == key)
    return "-" if value is None else form.format(value)


def summary(r):
    """The run in one line, the figures that compare builds."""
    f = r["figures"]
    shown = [k for k, _, _ in FIGURES if not k.startswith("shot_") or f[k] is not None]
    head = f"flicker {r.get('label', 'run')} {r['model']} {r['version']} {r['seconds']:.0f} s {f['steps']} steps"
    note = "" if r["valid"] else " INVALID: the view changed during the run"
    if r["run"].upper() != "RUN":
        note += f" (run state {r['run']}: every step keeps its picture)"
    return head + ": " + " ".join(f"{label} {fmt(k, f[k])}" for k, label, _ in FIGURES if k in shown) + note


def compare(a, b):
    """The figures of `a` and `b` side by side with b / a, and why the two may not be comparable."""
    warn = [f"{x.get('label', 'run')}: invalid, the view changed during the run" for x in (a, b) if not x["valid"]]
    for k in ("model", "view", "poll", "shots", "run"):
        if a.get(k) != b.get(k):
            warn.append(f"{k} differs: {a.get(k)} / {b.get(k)}")
    la, lb = a.get("label", "a"), b.get("label", "b")
    rows = [f"| figure | {la} | {lb} | {lb} / {la} |", "|---|---|---|---|"]
    for k, label, _ in FIGURES:
        x, y = a["figures"].get(k), b["figures"].get(k)
        ratio = f"{y / x:.2f}x" if x and y is not None else "-"
        rows.append(f"| {label} | {fmt(k, x)} | {fmt(k, y)} | {ratio} |")
    return "\n".join(rows), warn


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--host")
    ap.add_argument("--port", type=int, default=5555)
    ap.add_argument("--seconds", type=float, default=60.0)
    ap.add_argument("--poll", type=float, default=0.01, help="seconds between two PICTures queries")
    ap.add_argument("--shots", type=float, default=0.0, help="seconds between two screenshots, 0: none")
    ap.add_argument("--label", default="run")
    ap.add_argument("--out")
    ap.add_argument("--compare", nargs=2, metavar=("A", "B"))
    o = ap.parse_args(argv)
    if o.compare:
        a, b = (json.loads(Path(p).read_text()) for p in o.compare)
        table, warn = compare(a, b)
        print(table)
        for w in warn:
            print(f"flicker-meter: not comparable: {w}", file=sys.stderr)
        return 2 if warn else 0
    if not o.host:
        ap.error("--host or --compare")
    if o.seconds < 2 or o.poll <= 0 or o.shots < 0 or (o.shots and o.shots < 1):
        ap.error("--seconds of at least 2, a positive --poll, --shots 0 or at least 1")
    link = Link(o.host, o.port, timeout=10.0, nodelay=True)
    try:
        r = run(link, o.seconds, o.poll, o.shots)
    finally:
        link.close()
    r["label"] = o.label
    print(summary(r))
    if o.out:
        Path(o.out).write_text(json.dumps(r, indent=1) + "\n")
    return 0 if r["valid"] else 1


if __name__ == "__main__":
    sys.exit(main())
