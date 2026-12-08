#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""device-bench.py: the waveform performance of a running OOS, view by view, over SCPI only.

  tools/device-bench.py --host <ip> --out main.json              every view, once
  tools/device-bench.py --host <ip> --runs 3 --out main.json     three runs a view: median and spread
  tools/device-bench.py --host <ip> --views 4ch-1us-peak,4ch-1us-zoom
  tools/device-bench.py --host <ip> --triggered --out normal.json   require trigger delivery
  tools/device-bench.py --host <ip> --display DOTS --out dots.json  every view with Dots On instead of `*RST`'s type
  tools/device-bench.py --compare installed.json main.json       the two side by side, as a table
  tools/device-bench.py --check main.json --baseline tools/bench/dho924s.json   exit 1 on a step back
  tools/device-bench.py --list                                   the views

The wiring: the generator's output on CH1 (`--gen-ch`), the other inputs open. Each view starts from `*RST`, as
`device-test.py` does, with the generator's 100 kHz square of 0 to 3.3 V, settles (`--settle`, 6 s) and is measured
(`--measure`, 12 s) from the counters of `:SYSTem:STATe?`: pictures a second, records shown (`used`), acquired and
dropped a second, the median step and render time; then the median and p90 of `*OPC?` and of a query
(`:TIMebase:SCALe?`), timed on this computer. With each run it notes the waveform type the view drew with
(`:DISPlay:TYPE?`) and the live-compression factor (`compress k`); `--compare` names the views where the two results
differ in either, since their rates do not measure the same work. The 18 views of the set `fork` are those of the
comparison with the fork yottabytesolutions/oos (issue #432); the set `extra` adds Peak below the full rate and Average
with its count.
Before the first view it queries every setting a run changes (`setup_items`, the generator's output, Run or Stop); at
the end, also after a failure or Ctrl-C, it sets them again on a new connection (the generator's output off first, with
Ctrl-C held back until it reads back off, its settings only then) and reads them back; an output that was on goes on
again last, only once every setting of the generator reads back as it was, and stays off otherwise. A setting it could
not restore is named on stderr and under `not_restored` in the result, and the run ends with 3; an interrupted run whose
setup is back ends with 130. It writes settings, nothing else. It runs when a release is prepared and on request, not
for every pull request (docs/device-testing.md, "Waveform performance").
"""
import argparse
import json
import math
import re
import signal
import statistics
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from oosclient import Link, LinkError  # noqa: E402

# (name, channels on, s/div, acquisition type, zoom s/div or None, depth or None, extra commands)
VIEWS = {
    "fork": [
        ("1ch-5ns", 1, 5e-9, "NORM", None, None, ()),
        ("1ch-50ns", 1, 50e-9, "NORM", None, None, ()),
        ("1ch-200ns", 1, 200e-9, "NORM", None, None, ()),
        ("1ch-1us", 1, 1e-6, "NORM", None, None, ()),
        ("1ch-10us", 1, 10e-6, "NORM", None, None, ()),
        ("1ch-100us", 1, 100e-6, "NORM", None, None, ()),
        ("1ch-1ms", 1, 1e-3, "NORM", None, None, ()),
        ("2ch-1us", 2, 1e-6, "NORM", None, None, ()),
        ("4ch-5ns", 4, 5e-9, "NORM", None, None, ()),
        ("4ch-200ns", 4, 200e-9, "NORM", None, None, ()),
        ("4ch-1us", 4, 1e-6, "NORM", None, None, ()),
        ("4ch-10us", 4, 10e-6, "NORM", None, None, ()),
        ("4ch-1us-peak", 4, 1e-6, "PEAK", None, None, ()),
        ("4ch-1us-hires", 4, 1e-6, "HRES", None, None, ()),
        ("4ch-1us-average", 4, 1e-6, "AVER", None, None, ()),
        ("4ch-1us-zoom", 4, 1e-6, "NORM", 2e-7, None, ()),
        ("4ch-1us-measure", 4, 1e-6, "NORM", None, None,
         (":MEAS:ITEM VPP,CHAN1", ":MEAS:ITEM FREQ,CHAN1", ":MEAS:ITEM VRMS,CHAN1", ":MEAS:ITEM PDUT,CHAN1")),
        ("4ch-1us-again", 4, 1e-6, "NORM", None, None, ()),
    ],
    "extra": [
        ("4ch-100us-peak-1k", 4, 100e-6, "PEAK", None, "1k", ()),
        ("4ch-100us-peak-10k", 4, 100e-6, "PEAK", None, "10k", ()),
        ("4ch-1us-average-64", 4, 1e-6, "AVER", None, None, (":ACQ:AVER 64",)),
        ("1ch-1ms-zoom", 1, 1e-3, "NORM", 1e-5, None, ()),
    ],
}

# the measured fields, and how a step back is judged against a baseline: (field, worse when, tolerance as a factor,
# tolerance added in the field's unit)
FIELDS = ["pics_s", "used_s", "acq_s", "dropped_s", "step_ms", "render_ms", "opc_ms", "opc_p90_ms", "query_ms"]
LIMITS = [("pics_s", "lower", 0.95, 0.0), ("used_s", "lower", 0.85, 0.0), ("step_ms", "higher", 1.3, 1.0),
          ("opc_ms", "higher", 1.5, 2.0)]
TRIGGER_COUNTERS = (("acq", "acquired"), ("used", "used"))


class IncompatibleResults(ValueError):
    """The results cannot be used for a comparison."""


def all_views():
    return [v for vs in VIEWS.values() for v in vs]


def pick(spec):
    """The views of `spec`: a set name (`fork`, `extra`, `all`) or view names, comma-separated."""
    out = []
    for part in spec.split(","):
        if part == "all":
            out += all_views()
        elif part in VIEWS:
            out += VIEWS[part]
        else:
            found = [v for v in all_views() if v[0] == part]
            if not found:
                raise SystemExit(f"device-bench: no view {part!r} (--list names them)")
            out += found
    return out


def parse_state(text):
    """The counters of a `:SYSTem:STATe?` line (NaN for one that is missing)."""
    def num(pattern, convert=float):
        m = re.search(pattern, text)
        return convert(m[1]) if m else math.nan
    return {"t": time.monotonic(), "fps": num(r"fps ([\d.]+)"), "frames": num(r"frames (\d+)"),
            "k": num(r"\bcompress k (\d+)", int),
            "acq": num(r"\bacquired (\d+)(?= |$)", int), "used": num(r"\bacquired \d+ used (\d+)(?= |$)", int),
            "dropped": num(r"acquired \d+ used \d+ dropped (\d+)"), "step": num(r"step ([\d.]+) ms"),
            "render": num(r"render ([\d.]+) ms"), "present": num(r"present ([\d.]+) ms"),
            "panel": num(r"gpu panel ([\d.]+)")}


def rates(a, b, steps, renders):
    """One measurement from the counters `a` before and `b` after, and the step and render times read meanwhile."""
    dt = max(b["t"] - a["t"], 1e-9)
    med = lambda v: statistics.median(v) if v else math.nan  # noqa: E731
    return {"pics_s": (b["frames"] - a["frames"]) / dt, "used_s": (b["used"] - a["used"]) / dt,
            "acq_s": (b["acq"] - a["acq"]) / dt, "dropped_s": (b["dropped"] - a["dropped"]) / dt,
            "step_ms": med(steps), "render_ms": med(renders)}


def p90(v):
    s = sorted(v)
    return s[min(len(s) - 1, int(0.9 * len(s)))] if s else math.nan


def timed(link, command, n, pause=0.03):
    """Round trips of `command`, timed on this computer (ms)."""
    out = []
    for i in range(n):
        t = time.perf_counter()
        link.query(command)
        out.append((time.perf_counter() - t) * 1e3)
        time.sleep(pause * (i % 4))
    return out


def setup(link, gen_ch, view, sweep="AUTO", display=None):
    name, nch, tdiv, typ, zoom, depth, extra = view
    for c in ["*RST", "*CLS", ":SOUR:FUNC SQU", ":SOUR:FREQ 100000", ":SOUR:VOLT 3.3", ":SOUR:VOLT:OFFS 1.65",
              ":SOUR:OUTP ON", f":CHAN{gen_ch}:SCAL 1", f":CHAN{gen_ch}:OFFS -1.65", f":TRIG:EDGE:SOUR CHAN{gen_ch}",
              ":TRIG:EDGE:LEV 1.65", ":TRIG:EDGE:SLOP POS", f":TRIG:SWE {sweep}"]:
        link.send(c)
    on = [gen_ch] + [c for c in range(1, 5) if c != gen_ch][: nch - 1]
    for c in range(1, 5):
        link.send(f":CHAN{c}:DISP {'ON' if c in on else 'OFF'}")
    link.send(f":ACQ:TYPE {typ}")
    link.send(f":ACQ:MDEP {depth or 'AUTO'}")
    link.send(f":TIM:SCAL {tdiv}")
    link.send(f":TIM:DEL:ENAB {'ON' if zoom else 'OFF'}")
    if zoom:
        link.send(f":TIM:DEL:SCAL {zoom}")
    for c in extra:
        link.send(c)
    if display:
        link.send(f":DISP:TYPE {display}")
    link.send(":RUN")
    link.query("*OPC?")


def require_normal(link, boundary):
    sweep = link.query(":TRIG:SWE?")
    if sweep.upper() not in ("NORM", "NORMAL"):
        raise ValueError(f"{boundary}: expected Normal sweep, got {sweep!r}")


def check_counters(state, previous):
    for key, name in TRIGGER_COUNTERS:
        value = state[key]
        if math.isnan(value):
            raise ValueError(f"missing {name} counter in :SYST:STAT?")
        if previous is not None and value < previous[key]:
            raise ValueError(f"{name} counter reset ({previous[key]} to {value})")


def measure(link, view, gen_ch, settle, length, triggered=False, display=None):
    setup(link, gen_ch, view, "NORM" if triggered else "AUTO", display)
    time.sleep(settle)
    if triggered:
        require_normal(link, "start")
    a = parse_state(link.query(":SYST:STAT?"))
    if triggered:
        check_counters(a, None)
    previous = a
    steps, renders = [], []
    end = a["t"] + length
    while time.monotonic() < end:
        time.sleep(1)
        s = parse_state(link.query(":SYST:STAT?"))
        if triggered:
            check_counters(s, previous)
        previous = s
        steps.append(s["step"])
        renders.append(s["render"])
    b = parse_state(link.query(":SYST:STAT?"))
    if triggered:
        require_normal(link, "end")
        check_counters(b, previous)
        for key, name in TRIGGER_COUNTERS:
            if b[key] == a[key]:
                raise ValueError(f"{name} counter did not advance during "
                                 "measurement (check generator wiring and trigger settings)")
    r = rates(a, b, steps, renders)
    opc = timed(link, "*OPC?", 40)
    query = timed(link, ":TIM:SCAL?", 20)
    r.update(opc_ms=statistics.median(opc), opc_p90_ms=p90(opc), query_ms=statistics.median(query))
    r.update(srate=link.query(":ACQ:SRAT?"), mdep=link.query(":ACQ:MDEP?"))
    # what the view drew with: a waveform type or a compression that differs between two builds is other work
    r.update(display=link.query(":DISP:TYPE?"), compress_k=None if math.isnan(b["k"]) else b["k"])
    return r


def summary(runs):
    """Median, low and high of each field over the runs of a view."""
    out = {}
    for k in FIELDS:
        v = [r[k] for r in runs if not math.isnan(r[k])]
        out[k] = {"median": statistics.median(v), "low": min(v), "high": max(v)} if v else None
    return out


def build_of(link):
    """`*IDN?` without the serial number: the model and the program's version."""
    p = link.query("*IDN?").split(",")
    return {"model": p[1] if len(p) > 1 else "?", "version": p[3] if len(p) > 3 else "?"}


def print_view(name, s):
    print(f"{name:22} " + "  ".join(f"{k} {fmt(s[k])}" for k in ("pics_s", "used_s", "step_ms", "opc_ms")),
          flush=True)


# the exit status of a run whose setup could not be restored in full, whatever the measurement did (1 is a failed
# measurement or a step back, 2 results that cannot be compared); an interrupted run with its setup restored ends
# with 130, as a shell's Ctrl-C
NOT_RESTORED = 3
INTERRUPTED = 130
# an answer of `:SYST:ERR?`: a number and a quoted text (`0,"No error"`, `-113,"Undefined header"`)
ERROR_ANSWER = re.compile(r'^[+-]?\d+,"')


class RestoreIncomplete(RuntimeError):
    """A run ended with an exception and its setup could not be restored in full: `missing` names what."""

    def __init__(self, missing):
        super().__init__("; ".join(missing))
        self.missing = missing


def setup_items():
    """Every setting a run or its `*RST` changes, as (query, setter with `{}` for the value), in the order a restore
    sets them: the fine switches and the vertical expansion reference before the scales, a probe before the scale it
    multiplies, a scale before the offset it limits, the main time base before the zoom it bounds, the trigger source
    before its level. `*RST` at the start of each view resets more than this (math, decoders, cursors and the rest
    that docs/device-testing.md names); that stays as `*RST` left it. The generator's output is not here: `restore`
    switches it off first and back on last."""
    # the fine scale and the expansion reference are one switch for every channel, asked and set on CH1
    items = [(":CHAN1:VERN?", ":CHAN1:VERN {}"), (":CHAN1:EXP?", ":CHAN1:EXP {}")]
    for c in range(1, 5):
        items += [(f":CHAN{c}:{k}?", f":CHAN{c}:{k} {{}}")
                  for k in ("DISP", "PROB", "UNIT", "COUP", "BWL", "INV", "SCAL", "OFFS", "BIAS")]
    items += [(f"{k}?", f"{k} {{}}") for k in (
        ":TIM:VERN", ":TIM:HREF:MODE", ":TIM:SCAL", ":TIM:OFFS", ":TIM:DEL:ENAB", ":TIM:DEL:SCAL", ":TIM:DEL:OFFS",
        ":TIM:XY:Z", ":TIM:MODE", ":TIM:ROLL", ":ACQ:TYPE", ":ACQ:AVER", ":ACQ:COR", ":TRIG:MODE", ":TRIG:EDGE:SOUR",
        ":TRIG:EDGE:LEV", ":TRIG:EDGE:SLOP", ":TRIG:COUP", ":TRIG:HOLD", ":TRIG:NREJ", ":TRIG:SWE", ":DISP:GRAD:TIME",
        ":DISP:TYPE", ":DISP:WBR", ":DISP:GRID", ":DISP:GBR", ":DISP:RUL", ":DISP:COL")]
    # the memory depth as configured (`:ACQ:MDEP?` answers the depth in use, not Auto) and the measurement rows
    items += [(f":SYST:GET? {k}", f":SYST:SET {k} = {{}}") for k in ("mdepth", "meas", "meas2", "cat")]
    # the generator: its waveform, then the modulation, its type only when it is on (`restore_steps`)
    items += [(f"{k}?", f"{k} {{}}") for k in (
        ":SOUR:FUNC", ":SOUR:FUNC:SQU:DUTY", ":SOUR:FUNC:RAMP:SYMM", ":SOUR:FREQ", ":SOUR:VOLT", ":SOUR:VOLT:OFFS",
        ":SOUR:MOD:AM:DEPT", ":SOUR:MOD:FM:DEV", ":SOUR:MOD:PM:DEV", ":SOUR:MOD:AM:INT:FREQ", ":SOUR:MOD:AM:INT:FUNC",
        MOD_TYPE[:-1], ":SOUR:MOD")]
    return items


# the type of the generator's modulation: `NONE` while it is off, which the setter does not take
MOD_TYPE = ":SOUR:MOD:TYP?"
GEN_OUTPUT = ":SOUR:OUTP?"
GEN_OFF = ":SOUR:OUTP OFF"
GEN_ON = ":SOUR:OUTP ON"
RUN_STATE = ":TRIG:STAT?"


def ask(link, query):
    """The answer to `query`, or None when the scope refuses it (a channel the model lacks, a generator that is not
    fitted). OOS answers a refused query too, with the error's text, and keeps the error in its queue: the
    `:SYST:ERR?` sent right behind it always gives a second line, read here so the next answer is the next query's."""
    link.send(query)
    link.send(":SYST:ERR?")
    first = link.reply(what=repr(query)).decode(errors="replace").strip()
    error = link.reply(what=":SYST:ERR?").decode(errors="replace").strip()
    return None if ERROR_ANSWER.match(first) or not error.startswith("0,") else first


def drain_errors(link):
    """Reads the error queue empty, so `ask` and `restore` see only their own errors: the errors it held. `ask` takes
    any error behind a query as that query's refusal, so a stale one would drop a valid answer."""
    errors = []
    for _ in range(50):
        error = link.query(":SYST:ERR?")
        if error.startswith("0,"):
            break
        errors.append(error)
    return errors


def snapshot(link):
    """The values of `setup_items`, the generator's output and the run state, as the scope answers them, before the run
    changes anything: {query: answer}, without the queries this scope refuses. The error queue is read empty first:
    an error left from before (another client, an earlier run) would drop the first answer as refused, and that setting
    would be neither restored nor named."""
    drain_errors(link)
    values = {}
    for query in [q for q, _ in setup_items()] + [GEN_OUTPUT, RUN_STATE]:
        answer = ask(link, query)
        if answer is not None:
            values[query] = answer
    return values


def same(want, got):
    """An answer read back equals the one of the snapshot: numbers within rounding, words in any case."""
    try:
        return math.isclose(float(want), float(got), rel_tol=1e-6, abs_tol=1e-12)
    except ValueError:
        return want.strip().upper() == got.strip().upper()


def restore_steps(values):
    """The commands that put `values` back, in a safe order: the generator's output off, the settings, the run state.
    Each with the query whose answer it restores (None for the output off when it was on). The output goes on again
    only in `restore`, once the generator reads back as it was."""
    steps = []
    if GEN_OUTPUT in values:
        steps.append((None if was_on(values) else GEN_OUTPUT, GEN_OFF))
    steps += [(query, setter.format(values[query])) for query, setter in setup_items()
              if query in values and not (query == MOD_TYPE and values[query].upper() == "NONE")]
    if RUN_STATE in values:
        single = values.get(":TRIG:SWE?", "").upper().startswith("SING")
        stopped = values[RUN_STATE].upper() == "STOP"
        steps.append((RUN_STATE, ":STOP" if stopped else ":SING" if single else ":RUN"))
    return steps


def was_on(values):
    """The generator's output was on before the run."""
    return values.get(GEN_OUTPUT) not in (None, "0")


def setting(query):
    """The name of a setting in a line of the result: the command without `?` (`:CHAN1:SCAL`, `:SYST:GET mdepth`)."""
    return query.replace("?", "")


def restored(query, want, got, single):
    if query != RUN_STATE:
        return same(want, got)
    if want.upper() == "STOP":
        return got.upper() == "STOP"
    # running again; an armed Single may have fired meanwhile
    return single or got.upper() != "STOP"


class Shield:
    """Holds Ctrl-C back from its start until `release`: the restore's first step, the generator's output off and its
    read-back, runs to its end, so a second Ctrl-C cannot leave the run's waveform on the output. Main thread only."""

    def __init__(self):
        self.deferred, self.active = False, True
        self.previous = signal.signal(signal.SIGINT, self.defer)

    def defer(self, signum, frame):
        self.deferred = True

    def close(self):
        """Ctrl-C works again."""
        if self.active:
            signal.signal(signal.SIGINT, self.previous)
            self.active = False

    def release(self):
        """Ctrl-C works again; one that came meanwhile comes out now."""
        if self.active:
            self.close()
            if self.deferred:
                raise KeyboardInterrupt


def restore_anew(link, o, values):
    """`restore` on a new connection: after a reply timeout the old socket's file refuses every read, and a Ctrl-C
    during a query leaves its late reply there, which the restore would read as the answer to its own query. What
    could not be restored, as `restore` gives it; one line when no new connection could be made."""
    shield = Shield()
    try:
        try:
            link.close()
        except OSError:
            pass
        try:
            fresh = Link(o.host, o.port, timeout=30)
        except LinkError as error:
            return [f"restore not started, no new connection: {error}; nothing was set again, the generator's output "
                    "may still be on"]
        try:
            return restore(fresh, values, shield)
        finally:
            fresh.close()
    finally:
        shield.close()


def restore(link, values, shield=None):
    """Sets the values of `snapshot` again (`restore_steps`), then reads every one back. What could not be restored, one
    line each: a command the scope refused, an answer read back that differs, and, when the link dropped or Ctrl-C
    stopped the restore, the lines of `stopped`. Empty when the setup is back in full. The generator is set only once
    its output reads back off: otherwise its settings stay as the run left them, and they are named as not restored.
    An output that was on goes on again last, and only when every setting of the generator was taken and reads back as
    it was; else it stays off and is named as not restored."""
    # settled: confirmed, or named in a line of its own; failed: named as refused or read back different; sent: its
    # setter went out
    missing, settled, failed, sent = [], set(), set(), set()
    steps = restore_steps(values)
    on = was_on(values)
    # every query the restore confirms, in the order of its steps; the output last when it goes on again
    queries = list(dict.fromkeys([q for q, _ in steps if q] + ([GEN_OUTPUT] if on else [])))
    generator = [q for q, _ in setup_items() if q.startswith(":SOUR:")]
    single = values.get(":TRIG:SWE?", "").upper().startswith("SING")
    held = off = False
    try:
        if GEN_OUTPUT in values:
            # the first command on the connection, before the run's errors are read away: the output off, then the
            # errors (the last one, when there are any, may be its refusal) and its answer
            query, command = steps.pop(0)
            link.send(command)
            errors = drain_errors(link)
            got = ask(link, GEN_OUTPUT)
            off = got is not None and same("0", got)
            if not off:
                # the output may be on: a new waveform would reach whatever it is wired to
                held = True
                if errors:
                    settled.add(query)
                    missing.append(f"{command}: refused: {errors[-1]}")
                else:
                    missing.append(f"{setting(GEN_OUTPUT)}: wanted '0' before the generator is set, reads {got!r}")
                left = [q for q in queries if q.startswith(":SOUR:") and q not in settled]
                settled.update(left)
                missing.append("generator not set, its output not confirmed off; not restored: "
                               + ", ".join(setting(q) for q in left))
            elif query == GEN_OUTPUT:
                settled.add(query)
        # the output is off, or the generator held back: a Ctrl-C may stop the rest
        if shield:
            shield.release()
        drain_errors(link)
        for query, command in steps:
            if held and query and query.startswith(":SOUR:"):
                continue
            link.send(command)
            sent.add(query)
            error = link.query(":SYST:ERR?")
            if not error.startswith("0,"):
                settled.add(query)
                failed.add(query)
                missing.append(f"{command}: refused: {error}")
                # a command may leave more than one error: the next command and the read-back see only their own
                drain_errors(link)
        link.query("*OPC?")
        # an output that was on is confirmed below, after the generator
        for query in [q for q in queries if q not in settled and not (on and q == GEN_OUTPUT)]:
            got = ask(link, query)
            settled.add(query)
            if got is None or not restored(query, values[query], got, single):
                failed.add(query)
                missing.append(f"{setting(query)}: wanted {values[query]!r}, reads {got!r}")
        # `*RST` cleared the table of the arbitrary waveform, and no query reads it: the function comes back, the
        # waveform does not
        arb = values.get(":SOUR:FUNC?", "").strip().upper().startswith("ARB")
        if arb and not held:
            missing.append(":SOUR:ARB:DATA: the arbitrary waveform, cleared by *RST and read by no query, is not "
                           "restored; load it again")
        if on and GEN_OUTPUT not in settled and arb:
            # the default table, not the user's waveform, would reach whatever the output is wired to
            settled.add(GEN_OUTPUT)
            missing.append(f"{setting(GEN_OUTPUT)}: left off, the arbitrary waveform is not restored")
        if on and GEN_OUTPUT not in settled:
            wrong = [q for q in generator if q not in values or q in failed]
            if wrong:
                # the run's waveform, or a part of it, would reach whatever the output is wired to
                settled.add(GEN_OUTPUT)
                missing.append(f"{setting(GEN_OUTPUT)}: left off, the generator does not read back as it was: "
                               + ", ".join(setting(q) for q in wrong))
            else:
                # from here the output may be on again, whether or not its read-back comes
                off = False
                link.send(GEN_ON)
                error = link.query(":SYST:ERR?")
                if not error.startswith("0,"):
                    settled.add(GEN_OUTPUT)
                    missing.append(f"{GEN_ON}: refused: {error}")
                else:
                    got = ask(link, GEN_OUTPUT)
                    settled.add(GEN_OUTPUT)
                    if got is None or not same(values[GEN_OUTPUT], got):
                        missing.append(f"{setting(GEN_OUTPUT)}: wanted {values[GEN_OUTPUT]!r}, reads {got!r}")
    except (LinkError, KeyboardInterrupt) as error:
        missing += stopped(error, queries, settled, failed, sent, off)
    return missing


def stopped(error, queries, settled, failed, sent, off):
    """The lines of a restore that a lost link or Ctrl-C stopped before every setting was confirmed: that it stopped
    and why, how far it came, the generator's output, then the settings sent but not read back and those not sent.
    The settings in `settled` have a line of their own already, or are back."""
    why = ("Ctrl-C stopped the restore" if isinstance(error, KeyboardInterrupt)
           else f"the link to the scope was lost during the restore ({error})")
    confirmed = len([q for q in queries if q in settled and q not in failed])
    lines = [f"{why}: the setup is only partly restored; {confirmed} of {len(queries)} settings confirmed, the rest "
             "is named here"]
    if GEN_OUTPUT in queries and GEN_OUTPUT not in settled:
        lines.append(f"{setting(GEN_OUTPUT)}: left off, it was on before the run" if off
                     else f"{setting(GEN_OUTPUT)}: not confirmed off, the generator's output may still be on")
    left = [q for q in queries if q not in settled and q != GEN_OUTPUT]
    unread = [setting(q) for q in left if q in sent]
    unsent = [setting(q) for q in left if q not in sent]
    if unread:
        lines.append("sent, not read back: " + ", ".join(unread))
    if unsent:
        lines.append("not sent: " + ", ".join(unsent))
    return lines


def bench(o):
    """Every view, between a snapshot of the setup and its restore. The restore runs however the run ends: complete,
    failed or interrupted with Ctrl-C; with `--out` the result is written in each case, with `not_restored` when the
    restore was incomplete. An exception of the run comes out after it (`RestoreIncomplete` from it then)."""
    views = pick(o.views)
    link = Link(o.host, o.port, timeout=30)
    result = {"label": o.label, "date": time.strftime("%Y-%m-%d %H:%M"), "model": "?", "version": "?",
              "settle_s": o.settle, "measure_s": o.measure, "runs": o.runs, "views": {}}
    if o.triggered:
        result["mode"] = "triggered"
    if o.display:
        result["display"] = o.display
    values, pending, stage = None, None, "identification"
    try:
        result.update(build_of(link))
        stage = "snapshot"
        values = snapshot(link)
        stage = "run"
        for view in views:
            runs = []
            try:
                for repeat in range(1, o.runs + 1):
                    runs.append(measure(link, view, o.gen_ch, o.settle, o.measure, o.triggered, o.display))
            except (ValueError, LinkError) as error:
                if not o.triggered:
                    raise
                result.update(valid=False, failure={"view": view[0], "repeat": repeat, "message": str(error),
                                                    "completed_runs": runs})
                break
            s = summary(runs)
            result["views"][view[0]] = {"runs": runs, "summary": s}
            if not o.triggered:
                print_view(view[0], s)
    except LinkError as error:
        if not o.triggered or values is not None:
            pending = error
        else:
            what = "scope identification (*IDN?)" if stage == "identification" else "the snapshot of the setup"
            result.update(valid=False, failure={"stage": stage, "message": f"{what} failed: {error}"})
    except BaseException as error:  # Ctrl-C and any other end of the run: the setup goes back first
        pending = error
    # before the snapshot nothing was changed, so there is nothing to restore
    missing = restore_anew(link, o, values) if values is not None else []
    if isinstance(pending, KeyboardInterrupt):
        result.update(valid=False, failure={"stage": "interrupted", "message": "interrupted (Ctrl-C)"})
    elif pending is not None:
        result.update(valid=False, failure={"stage": stage, "message": f"{type(pending).__name__}: {pending}"})
    if missing:
        result["not_restored"] = missing
        if o.triggered:
            result["valid"] = False
            result.setdefault("failure", {"message": "the setup was not restored in full"})
    if o.out:
        Path(o.out).write_text(json.dumps(result, indent=1) + "\n")
    if pending is not None:
        if missing:
            raise RestoreIncomplete(missing) from pending
        raise pending
    if o.triggered and result.get("valid", True):
        for name, view_result in result["views"].items():
            print_view(f"{name} (triggered)", view_result["summary"])
    return result


def fmt(s):
    if s is None:
        return "-"
    m = s["median"]
    text = f"{m:,.0f}" if abs(m) >= 100 else f"{m:.1f}"
    return text + (f" ({s['low']:.3g}-{s['high']:.3g})" if s["high"] != s["low"] else "")


def value(r, view, field):
    s = r["views"].get(view, {}).get("summary", {}).get(field)
    return None if s is None else s["median"]


def require_valid(result):
    if result.get("valid", True) is not True:
        raise IncompatibleResults(f"invalid result {result.get('label')!r}")


def require_matching_sweeps(a, b):
    for result in (a, b):
        require_valid(result)
    mode_a, mode_b = (r.get("mode", "auto") for r in (a, b))
    if mode_a != mode_b:
        raise IncompatibleResults(f"sweep mode mismatch ({a['label']!r}: {mode_a!r}, {b['label']!r}: {mode_b!r})")
    if mode_a not in ("auto", "triggered"):
        raise IncompatibleResults(f"unknown sweep mode {mode_a!r}")


def drew_with(r, view):
    """The waveform types and compression factors the runs of `view` noted, each as a sorted tuple; None for a result
    written before the tool noted them or whose state line did not report the factor."""
    runs = r["views"].get(view, {}).get("runs") or []
    if not runs or any(x.get(k) is None for x in runs for k in ("display", "compress_k")):
        return None
    return tuple(tuple(sorted({str(x[k]) for x in runs})) for k in ("display", "compress_k"))


def unlike(a, b):
    """One line for each view of both results whose runs drew with another waveform type or compression factor."""
    out = []
    for view in [v for v in a["views"] if v in b["views"]]:
        x, y = drew_with(a, view), drew_with(b, view)
        if x is None or y is None or x == y:
            continue
        parts = [f"{name} {'/'.join(p)} vs {'/'.join(q)}" for name, p, q in zip(("display", "compress k"), x, y)
                 if p != q]
        out.append(f"{view}: {', '.join(parts)}")
    return out


def compare(a, b, fields=("pics_s", "used_s", "step_ms", "opc_ms")):
    """A markdown table of `a` against `b`, view by view: both values and the ratio b / a; below it the views whose
    runs drew with another waveform type or compression factor (`unlike`)."""
    require_matching_sweeps(a, b)
    la, lb = a["label"], b["label"]
    head = "| View | " + " | ".join(f"{f} {la} / {lb} ({lb} ÷ {la})" for f in fields) + " |"
    rows = [head, "|" + "---|" * (len(fields) + 1)]
    for view in [v for v in a["views"] if v in b["views"]]:
        cells = []
        for f in fields:
            x, y = value(a, view, f), value(b, view, f)
            ratio = f"{y / x:.2f}x" if x and y is not None else "-"
            cells.append(f"{x if x is None else round(x, 1)} / {y if y is None else round(y, 1)} ({ratio})")
        rows.append(f"| {view} | " + " | ".join(cells) + " |")
    differ = unlike(a, b)
    if differ:
        rows += ["", f"Not the same work ({la} vs {lb}):"] + [f"- {line}" for line in differ]
    return "\n".join(rows)


def regressions(run, base, subset=False):
    """The steps back of `run` against `base`: one line each, by the limits of `LIMITS`. A view or value of the
    baseline the run lacks is one too, unless `subset` says the run measures a part of the views on purpose."""
    require_matching_sweeps(run, base)
    if run.get("model") != base.get("model"):
        raise IncompatibleResults(f"the run is of a {run.get('model')}, the baseline of a {base.get('model')}")
    out = []
    for view in base["views"]:
        if view not in run["views"]:
            if not subset:
                out.append(f"{view}: not in the run")
            continue
        for field, worse, factor, add in LIMITS:
            b, r = value(base, view, field), value(run, view, field)
            if b is None:
                continue
            if r is None:
                out.append(f"{view}: no {field} in the run")
                continue
            if worse == "lower" and r < b * factor - add:
                out.append(f"{view}: {field} {r:.1f} below {b * factor - add:.1f} (baseline {b:.1f})")
            if worse == "higher" and r > b * factor + add:
                out.append(f"{view}: {field} {r:.1f} above {b * factor + add:.1f} (baseline {b:.1f})")
    return out


def report_not_restored(missing):
    print("device-bench: the setup is not restored in full; set these by hand:", file=sys.stderr)
    for line in missing:
        print(f"device-bench: not restored: {line}", file=sys.stderr)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--host")
    ap.add_argument("--port", type=int, default=5555)
    ap.add_argument("--views", default="fork,extra", help="sets (fork, extra, all) or view names, comma-separated")
    ap.add_argument("--runs", type=int, default=1)
    ap.add_argument("--settle", type=float, default=6.0)
    ap.add_argument("--measure", type=float, default=12.0)
    ap.add_argument("--triggered", action="store_true", help="use Normal sweep and require acquired and used progress")
    ap.add_argument("--gen-ch", type=int, default=1, help="the input the generator's output is wired to")
    ap.add_argument("--display", choices=("DOTS", "VECT", "AUTO"),
                    help="the waveform type of every view, set after *RST (default: what *RST gives)")
    ap.add_argument("--label", default="run")
    ap.add_argument("--out")
    ap.add_argument("--compare", nargs=2, metavar=("A", "B"))
    ap.add_argument("--check", metavar="RUN")
    ap.add_argument("--baseline")
    ap.add_argument("--subset", action="store_true", help="--check: the run measures a part of the views on purpose")
    ap.add_argument("--list", action="store_true")
    o = ap.parse_args(argv)
    if o.list:
        for set_name, vs in VIEWS.items():
            for v in vs:
                print(f"{set_name:6} {v[0]}")
        return 0
    if not (o.compare or o.check):
        if not o.host:
            ap.error("--host, --compare, --check or --list")
        if o.triggered and (o.runs < 1 or not math.isfinite(o.measure) or o.measure <= 0):
            ap.error("--triggered needs positive --runs and a finite positive --measure")
    try:
        if o.compare:
            a, b = (json.loads(Path(p).read_text()) for p in o.compare)
            print(compare(a, b))
            return 0
        try:
            run = json.loads(Path(o.check).read_text()) if o.check else bench(o)
        except RestoreIncomplete as error:
            cause = error.__cause__
            interrupted = isinstance(cause, KeyboardInterrupt)
            if interrupted:
                what = "interrupted (Ctrl-C)"
            elif isinstance(cause, LinkError):
                what = f"link lost: {cause}"
            else:
                what = f"{type(cause).__name__}: {cause}"
            print(f"device-bench: {what}", file=sys.stderr)
            report_not_restored(error.missing)
            return NOT_RESTORED
        except KeyboardInterrupt:
            print("device-bench: interrupted (Ctrl-C); the setup is back as it was", file=sys.stderr)
            return INTERRUPTED
        except LinkError as error:
            # an Auto run (a triggered one writes the failure into its result): the restore, on a new connection,
            # brought the setup back, or it was not changed yet
            print(f"device-bench: link lost: {error}; the setup is back as it was", file=sys.stderr)
            return 1
        if not o.check and "failure" in run:
            failure = run["failure"]
            context = ""
            if "view" in failure:
                context = f"{failure['view']} repeat {failure['repeat']}/{run['runs']}: "
            print(f"device-bench: {context}{failure['message']}", file=sys.stderr)
        if not o.check and "not_restored" in run:
            report_not_restored(run["not_restored"])
            return NOT_RESTORED
        if not o.check and "failure" in run:
            return 1
        require_valid(run)
        if o.baseline:
            base = json.loads(Path(o.baseline).read_text())
            bad = regressions(run, base, o.subset)
            for line in bad:
                print("STEP BACK", line)
            print(f"device-bench: {len(bad)} steps back against {o.baseline}")
            return 1 if bad else 0
        return 0
    except IncompatibleResults as error:
        print(f"device-bench: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
