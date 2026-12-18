# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""tools/bench-power.sh against stand-ins for the outlet (curl, or a program) and the scope (ssh): what it switches,
and when it refuses to cut the power (ADR 0070). No network, no outlet, no scope."""
import importlib.util
import os
import re
import shutil
import stat
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# how long a test waits for something that, when the tool works, happens at once: a guard against a hang, not a time
# the tool must keep (ADR 0020), so it is far above any run on a loaded computer
HANG = 60
# words of the commands sent to the scope that the shell itself runs, not busybox
SHELL_BUILTINS = {"exec", "exit", "read", "trap"}  # and `{ ...; }`, if, case, which the reader leaves out

# curl URL...: appends the URL to $LOG and answers like a Shelly or a Tasmota plug that is on
CURL = r'''#!/bin/sh
for a; do url=$a; done
echo "$url" >> "$LOG"
case $url in
*Switch.GetStatus*) echo '{"id":0,"output":true}' ;;
*cmnd=Power) echo '{"POWER":"OFF"}' ;;
*) echo '{}' ;;
esac
'''
# ssh ... COMMAND, by the command it is sent:
# - the mcu restart (`sh -s`, the script on its input, which takes the lock): a scope whose lock is taken (exit 1) or
#   busy (exit 3; SCOPE=watching: busy with only the start-up watcher);
#   else `held`; MCU=other: not a dho board (exit 4), MCU=busycard: the card not closed (exit 6), MCU=dropped: the
#   session drops before `closed` (255), MCU=closedonly: after `closed`, before the frame (255), MCU=closedcut: after
#   `closed` the power goes but `sent` is lost on the way (255, a race of a good restart); else `closed`, the
#   restart logged, `sent`, and the power goes (255; the time in $STATE/restarted), or MCU=stays (no cut, exit 5), or
#   MCU=noreopen (no cut, the card not writable again, exit 7), or MCU=nowrite (the port not written, exit 9). A
#   script without the frame's port is refused (exit 99).
#   NEXT=stock: the next power-on boots stock, so a script that asks oos-update (and was not sent `to_stock=1`) ends
#   after `held` (exit 8).
# - the outlet's lock (a command with `flock -n 9`): a scope that is down (exit 255), whose lock is taken (exit 1),
#   busy (exit 3), or that
#   holds its lock while its input stays open; then $STATE/released. Its command goes to $STATE/lockcmd; with
#   NEXT=stock a command that asks oos-update ends (exit 8).
# - the boot id: `old` until 2 s after a restart (nothing answers in between), then `new`; NEWID=never keeps `old`,
#   NEWID=now answers `new` at once
# - the probe: uptime and watchers (one watcher at the first look, none after; WATCH=never: none ever, 70 s up); the
#   verdict: VERDICT=good or bad, VERDICT=said the one line of oos-update in $SAID, VERDICT=empty says nothing,
#   VERDICT=down does not answer (255)
# - the ready probe of --until-up (the start-up list's last state, whether oos-ui runs): at the first look the list
#   still runs and oos-ui does not; then READY=end (default), abort, or never (still running); the start-up line
SSH = r'''#!/bin/sh
for a; do cmd=$a; done
[ "${SCOPE:-idle}" != down ] || exit 255
case $cmd in
*"sh -s"*)
	case ${SCOPE:-idle} in
	locked) exit 1 ;;
	busy) echo 412; echo busy; exit 3 ;;
	watching) echo 412; echo watching; echo busy; exit 3 ;;
	esac
	script=$(cat)
	case $script in *ttyS0*) ;; *) exit 99 ;; esac
	echo held
	case ${NEXT:-oos}:$script in stock:*"oos-update status"*) case $script in to_stock=1*) ;; *)
		echo "next power-on: not OOS"; exit 8 ;; esac ;; esac
	case ${MCU:-cuts} in
	other) echo "not a dho board"; exit 4 ;;
	busycard) echo "the card could not be closed"; exit 6 ;;
	dropped) exit 255 ;;
	esac
	echo closed
	[ "${MCU:-cuts}" != closedonly ] || exit 255
	if [ "${MCU:-cuts}" = closedcut ]; then echo restart >> "$LOG"; date +%s > "$STATE/restarted"; exit 255; fi
	[ "${MCU:-cuts}" != nowrite ] || { echo "the frame could not be written"; exit 9; }
	echo restart >> "$LOG"
	echo sent
	[ "${MCU:-cuts}" != stays ] || { echo "not restarted"; exit 5; }
	[ "${MCU:-cuts}" != noreopen ] || { echo "the card could not be made writable again"; exit 7; }
	date +%s > "$STATE/restarted"
	exit 255 ;;
*flock*)
	case ${SCOPE:-idle} in
	locked) exit 1 ;;
	busy) echo 412; echo busy; exit 3 ;;
	watching) echo 412; echo watching; echo busy; exit 3 ;;
	esac
	echo "$cmd" > "$STATE/lockcmd"
	case ${NEXT:-oos}:$cmd in stock:*"oos-update status"*) echo "next power-on: not OOS"; exit 8 ;; esac
	echo held
	cat >/dev/null
	: > "$STATE/released" ;;
*boot_id*)
	if [ "${FIRSTID:-}" = fail ] && [ ! -f "$STATE/idread" ]; then : > "$STATE/idread"; exit 255; fi
	if [ -f "$STATE/restarted" ] && [ "${NEWID:-}" != never ]; then
		[ "${NEWID:-}" = now ] || [ "$(date +%s)" -ge $(($(cat "$STATE/restarted") + 2)) ] || exit 255
		echo new
	else
		echo old
	fi ;;
*uptime*)
	# as `grep -c` does, the probe exits 1 when it counts no watcher
	if [ "${WATCH:-}" = never ]; then echo 70; echo 0; exit 1; fi
	if [ -f "$STATE/watched" ]; then echo 40; echo 0; exit 1; else : > "$STATE/watched"; echo 20; echo 1; fi ;;
*dmesg*)
	case ${VERDICT:-good} in empty) exit 0 ;; down) exit 255 ;; esac
	if [ "${VERDICT:-good}" = benign ]; then
		echo "oos-update: selection restored after a checked flush; one write failed and was retried"
		echo "start-up: 9.97 end"; exit 0
	fi
	if [ "${VERDICT:-good}" = said ]; then
		echo "oos-update: $SAID"; echo "start-up: 9.97 end"; exit 0
	fi
	if [ "${VERDICT:-good}" = rolledback ]; then
		echo "oos-update: trial of build B not confirmed: build A restored, rolled back"; echo "start-up: 9.97 end"; exit 0
	fi
	if [ "${VERDICT:-good}" = good ]; then
		echo "oos-update: build B on trial (start 1)"
		echo "oos-update: build B confirmed (trial passed)"
		echo "oos-update: persist mode: OOS armed for the next power-on"
	else
		echo "oos-update: build B on trial (start 1)"
		echo "Update B failed its first start (oos-ui did not run stable within 180 s). Build A restored: power-cycle."
	fi
	case ${READY:-end} in abort) echo "start-up: 9.10 abort AFE" ;; *) echo "start-up: 9.97 end" ;; esac ;;
*"pidof oos-ui"*)
	if [ ! -f "$STATE/looked" ]; then : > "$STATE/looked"; echo run; echo noui; exit 0; fi
	case ${READY:-end} in end) echo end ;; abort) echo abort ;; never) echo run ;; esac
	echo ui ;;
*oos-boot.status*)
	case ${READY:-end} in abort) echo "start-up: 9.10 abort AFE" ;; *) echo "start-up: 9.97 end" ;; esac ;;
true) exit 0 ;;
esac
'''
# the program of `cmd:`: logs what it was asked; `on` starts the scope stand-in anew (see SSH)
OUTLET = r'''#!/bin/sh
echo "outlet $1" >> "$LOG"
[ "$1" != status ] || echo on
[ "$1" != on ] || date +%s > "$STATE/restarted"
'''
# RESTART of the dho front panel, from hal/src/dho/panel.rs: the bytes the tool must send
PANEL = (ROOT / "hal" / "src" / "dho" / "panel.rs").read_text()
RESTART = bytes(int(x, 16) for x in re.search(r"pub const RESTART: \[u8; 5\] = \[([^\]]+)\]", PANEL).group(1)
                .replace(" ", "").split(","))
TOOL = (ROOT / "tools" / "bench-power.sh").read_text()


def judge_function():
    # `judge` of the tool: the lines from `judge() {` to the `}` at the start of a line
    return re.search(r"^judge\(\) \{\n.*?^\}$", TOOL, re.M | re.S).group(0)


def restart_script():
    # the script of the mcu restart: the lines between `restart_sh=$(cat <<'EOF'` and `EOF`
    return re.search(r"^restart_sh=\$\(cat <<'EOF'\n(.*?)^EOF$", TOOL, re.M | re.S).group(1)


# the tests run the scope's busy check on this computer: it looks for a program no computer runs, so a real oos-update
# here (a cargo test, a comparison in another tree) cannot make them fail
NOT_HERE = "pidof oos-update-not-on-this-computer"


def a_shell_with_read_t():
    # the lock command waits with read -t; dash's read has no -t, busybox sh and bash have it
    for name, args in (("busybox", ["sh"]), ("bash", [])):
        if shutil.which(name):
            return shutil.which(name), args
    return None, None


class BenchPower(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="oos-power-"))
        self.addCleanup(shutil.rmtree, self.dir)
        self.addCleanup(self.end_lingering)
        for name, text in (("curl", CURL), ("ssh", SSH), ("outlet", OUTLET)):
            p = self.dir / name
            p.write_text(text)
            p.chmod(p.stat().st_mode | stat.S_IXUSR)
        self.log = self.dir / "log"

    def lingering(self):
        # a line for a stand-in: a child that outlives it by far (30 s), as busybox timeout's watcher does
        return f"sleep 30 </dev/null >/dev/null 2>&1 & echo $! >> {self.dir / 'lingering'}\n"

    def end_lingering(self):
        f = self.dir / "lingering"
        for pid in (f.read_text().split() if f.exists() else []):
            subprocess.run(["kill", pid], stderr=subprocess.DEVNULL)

    def run_tool(self, *args, power="shelly:plug", scope="scope", **env):
        e = dict(os.environ, PATH=f"{self.dir}:{os.environ['PATH']}", LOG=str(self.log), OOS_POWER=power,
                 STATE=str(self.dir))
        for name in ("restarted", "watched", "released", "looked", "idread"):
            (self.dir / name).unlink(missing_ok=True)
        e.pop("OOS_SCOPE", None)
        if scope:
            e["OOS_SCOPE"] = scope
        e.update(env)
        out = subprocess.run(["sh", str(ROOT / "tools" / "bench-power.sh"), *args], env=e, capture_output=True,
                             text=True)
        calls = self.log.read_text().split() if self.log.exists() else []
        self.log.unlink(missing_ok=True)
        return out.returncode, out.stdout + out.stderr, calls

    def test_status_and_switching(self):
        rc, out, calls = self.run_tool("status")
        self.assertEqual((rc, out.strip()), (0, "on"))
        self.assertEqual(calls, ["http://plug/rpc/Switch.GetStatus?id=0"])
        rc, out, calls = self.run_tool("status", power="tasmota:plug")
        self.assertEqual((rc, out.strip()), (0, "off"))
        rc, _, calls = self.run_tool("on")
        self.assertEqual((rc, calls), (0, ["http://plug/rpc/Switch.Set?id=0&on=true"]))
        rc, _, calls = self.run_tool("off")
        self.assertEqual((rc, calls), (0, ["http://plug/rpc/Switch.Set?id=0&on=false"]))
        rc, _, calls = self.run_tool("cycle", "--wait", "0")
        self.assertEqual((rc, calls), (0, ["http://plug/rpc/Switch.Set?id=0&on=false",
                                           "http://plug/rpc/Switch.Set?id=0&on=true"]))
        rc, _, calls = self.run_tool("cycle", "--wait", "0", power=f"cmd:{self.dir / 'outlet'}")
        self.assertEqual((rc, calls), (0, ["outlet", "off", "outlet", "on"]))

    def test_no_power_cut_while_an_update_may_write(self):
        rc, out, calls = self.run_tool("off", SCOPE="busy")
        self.assertEqual((rc, calls), (2, []), "oos-update runs: nothing switched")
        self.assertIn("oos-update runs", out)
        rc, out, calls = self.run_tool("off", "--force", SCOPE="busy")
        self.assertEqual((rc, calls), (2, []), "--force never cuts a scope that answers and is busy")
        rc, out, calls = self.run_tool("cycle", "--wait", "0", SCOPE="locked")
        self.assertEqual((rc, calls), (2, []), "the update lock is taken")
        self.assertIn("lock", out)
        rc, out, calls = self.run_tool("cycle", "--wait", "0", SCOPE="down")
        self.assertEqual((rc, calls), (2, []), "the scope does not answer: it may be installing")
        rc, out, calls = self.run_tool("off", scope=None)
        self.assertEqual((rc, calls), (2, []), "nobody to ask")
        rc, _, calls = self.run_tool("off", "--force", SCOPE="down")
        self.assertEqual((rc, calls), (0, ["http://plug/rpc/Switch.Set?id=0&on=false"]),
                         "--force: a scope that is down")
        rc, _, calls = self.run_tool("on", SCOPE="down")
        self.assertEqual(rc, 0, "switching on asks nobody")

    def test_wrong_use(self):
        self.assertEqual(self.run_tool("status", power="")[0], 2)
        self.assertEqual(self.run_tool("status", power="zigbee:x")[0], 2)
        self.assertEqual(self.run_tool("cycle", "--wait", "x")[0], 2)
        self.assertEqual(self.run_tool("reboot")[0], 2)
        # a leading zero is no number to the shell's arithmetic: refused, for every command
        self.assertEqual(self.run_tool("cycle", "--wait", "09")[0], 2)
        self.assertEqual(self.run_tool("cycle", "--until-started", "--timeout", "08", power="mcu")[0], 2)
        # stock has no SSH: its start cannot be watched
        rc, out, calls = self.run_tool("cycle", "--to-stock", "--until-started", power="mcu")
        self.assertEqual((rc, calls), (2, []), out)
        # --until-up waits for a cut or a power-on, not with --until-started, nor for stock (no SSH there)
        for args in (("cycle", "--until-up", "--until-started"), ("cycle", "--until-up", "--to-stock"),
                     ("off", "--until-up"), ("status", "--until-up")):
            rc, out, calls = self.run_tool(*args, power="mcu")
            self.assertEqual((rc, calls), (2, []), f"{args}: {out}")
        # the same with an outlet, where off exists; --force only where a cut follows, --timeout only with a wait
        for args in (("off", "--until-up"), ("status", "--force"), ("on", "--force"), ("cycle", "--timeout", "60"),
                     ("off", "--timeout", "60")):
            rc, out, calls = self.run_tool(*args, power=f"cmd:{self.dir / 'outlet'}")
            self.assertEqual((rc, calls), (2, []), f"{args}: {out}")
        # --wait is the off time of a cycle, at most 300 s; --to-stock only where a cut follows
        for args in (("off", "--wait", "5"), ("on", "--wait", "5"), ("status", "--wait", "5"),
                     ("cycle", "--wait", "301"), ("status", "--to-stock"), ("on", "--to-stock")):
            rc, out, calls = self.run_tool(*args, power=f"cmd:{self.dir / 'outlet'}")
            self.assertEqual((rc, calls), (2, []), f"{args}: {out}")

    def test_mcu_cycle_restarts_the_scope_inside_the_lock(self):
        rc, out, calls = self.run_tool("cycle", power="mcu")
        self.assertEqual((rc, calls), (0, ["restart"]), out)
        self.assertIn("restart sent", out)
        rc, out, _ = self.run_tool("status", power="mcu")
        self.assertEqual((rc, out.strip()), (0, "on"))
        rc, out, _ = self.run_tool("status", power="mcu", SCOPE="down")
        self.assertEqual((rc, out.strip()), (0, "off"))

    def test_mcu_refusals(self):
        # off could not be undone from here, on has nothing to switch, and the cut keeps the rules of ADR 0070
        for args, env, why in ((("off",), {}, "no off"), (("on",), {}, "no on"),
                               (("cycle", "--wait", "5"), {}, "--wait"),
                               (("cycle",), {"SCOPE": "locked"}, "lock"), (("cycle",), {"SCOPE": "busy"}, "runs"),
                               (("cycle",), {"SCOPE": "down"}, "does not answer"),
                               (("cycle", "--force"), {"SCOPE": "down"}, "--force"),
                               (("cycle",), {"MCU": "other"}, "dho"),
                               (("cycle",), {"MCU": "busycard"}, "could not be closed"),
                               (("cycle",), {"MCU": "dropped"}, "not known"),
                               (("cycle",), {"MCU": "closedonly"}, "not known whether the restart was sent"),
                               (("cycle",), {"MCU": "nowrite"}, "could not be written")):
            rc, out, calls = self.run_tool(*args, power="mcu", **env)
            self.assertEqual((rc, calls), (2, []), f"{args} {env}: {out}")
            self.assertIn(why, out)
        rc, out, calls = self.run_tool("cycle", power="mcu", MCU="stays")
        self.assertEqual((rc, calls), (2, ["restart"]), out)
        self.assertIn("did not cut", out)
        rc, out, calls = self.run_tool("cycle", power="mcu", MCU="noreopen")
        self.assertEqual((rc, calls), (2, ["restart"]), out)
        self.assertIn("read-only", out)
        self.assertEqual(self.run_tool("cycle", power="mcu", scope=None)[0], 2)

    def test_no_cut_into_stock(self):
        # a scope whose next power-on boots stock (one-shot mode) would not come back to OOS: no cut, unless --to-stock
        off = "http://plug/rpc/Switch.Set?id=0&on=false"
        rc, out, calls = self.run_tool("cycle", power="mcu", NEXT="stock")
        self.assertEqual((rc, calls), (2, []), out)
        self.assertIn("--to-stock", out)
        rc, out, calls = self.run_tool("cycle", "--to-stock", power="mcu", NEXT="stock")
        self.assertEqual((rc, calls), (0, ["restart"]), out)
        rc, out, calls = self.run_tool("off", NEXT="stock")
        self.assertEqual((rc, calls), (2, []), out)
        self.assertIn("--to-stock", out)
        rc, out, calls = self.run_tool("off", "--to-stock", NEXT="stock")
        self.assertEqual((rc, calls), (0, [off]), out)
        self.assertNotIn("oos-update status", (self.dir / "lockcmd").read_text(), "--to-stock does not ask")
        # --to-stock lets only the next power-on go: the lock and a running oos-update still refuse
        for power in ("mcu", "shelly:plug"):
            rc, out, calls = self.run_tool("cycle", "--to-stock", power=power, SCOPE="busy", NEXT="stock")
            self.assertEqual((rc, calls), (2, []), f"{power}: {out}")
            self.assertIn("oos-update runs", out)
        # --force: a scope that does not answer cannot be asked; the outlet cuts as before
        rc, out, calls = self.run_tool("off", "--force", SCOPE="down", NEXT="stock")
        self.assertEqual((rc, calls), (0, [off]), out)

    def test_until_started_waits_and_judges_the_start(self):
        rc, out, calls = self.run_tool("cycle", "--until-started", power="mcu")
        self.assertEqual((rc, calls), (0, ["restart"]), out)
        for stage in ("down", "up", "done"):
            self.assertRegex(out, rf"(?m)^{stage} +\d+ s", out)
        self.assertIn("confirmed (trial passed)", out)
        rc, out, _ = self.run_tool("cycle", "--until-started", power="mcu", VERDICT="bad")
        self.assertEqual(rc, 3, "a trial that failed and was rolled back is no good start: " + out)
        self.assertIn("failed its first start", out)
        rc, out, calls = self.run_tool("cycle", "--wait", "0", "--until-started", power=f"cmd:{self.dir / 'outlet'}")
        self.assertEqual((rc, calls), (0, ["outlet", "off", "outlet", "on"]), out)
        self.assertRegex(out, r"(?m)^done +\d+ s", out)
        rc, out, _ = self.run_tool("on", "--until-started", power=f"cmd:{self.dir / 'outlet'}")
        self.assertEqual(rc, 2, "on --until-started is for a scope that is off: " + out)

    def test_until_up_ends_when_the_scope_is_ready(self):
        # down, up, then ready: the start-up list says `end` and oos-ui runs; the watcher's verdict is not waited for
        rc, out, calls = self.run_tool("cycle", "--until-up", power="mcu")
        self.assertEqual((rc, calls), (0, ["restart"]), out)
        for stage in ("down", "up", "ready"):
            self.assertRegex(out, rf"(?m)^{stage} +\d+ s", out)
        self.assertNotRegex(out, r"(?m)^done ", out)
        self.assertIn("start-up: 9.97 end", out)
        self.assertIn("confirms the start about 20 s later", out)
        rc, out, calls = self.run_tool("cycle", "--wait", "0", "--until-up", power=f"cmd:{self.dir / 'outlet'}")
        self.assertEqual((rc, calls), (0, ["outlet", "off", "outlet", "on"]), out)
        self.assertRegex(out, r"(?m)^ready +\d+ s", out)
        rc, out, _ = self.run_tool("cycle", "--until-up", power="mcu", READY="abort")
        self.assertEqual(rc, 3, "a start-up that aborted is no good start: " + out)
        self.assertIn("abort", out)
        # the new boot answers at once, so the wait reaches `ready` long before the time runs out on any computer
        rc, out, _ = self.run_tool("cycle", "--until-up", "--timeout", "10", power="mcu", READY="never", NEWID="now")
        self.assertEqual(rc, 1, out)
        self.assertIn("still waiting for: ready", out)
        rc, out, _ = self.run_tool("on", "--until-up", power=f"cmd:{self.dir / 'outlet'}")
        self.assertEqual(rc, 2, "on --until-up is for a scope that is off: " + out)

    def test_the_start_up_watcher_is_named(self):
        # right after a start (also after --until-up) only the watcher runs: the refusal says so, not "an update"
        for power in ("mcu", f"cmd:{self.dir / 'outlet'}"):
            rc, out, calls = self.run_tool("cycle", "--wait", "0", power=power, SCOPE="watching") if power != "mcu" \
                else self.run_tool("cycle", power=power, SCOPE="watching")
            self.assertEqual((rc, calls), (2, []), f"{power}: {out}")
            self.assertIn("start-up watcher", out)
            self.assertNotIn("busy", out.split(), "the scope's own lines stay out of the message")

    def test_the_busy_check_tells_the_watcher(self):
        # the real busy check, run here: pidof and ps stand in for the scope's, with only the watcher running, or an
        # install
        busy = re.search(r"^busy_cmd='(.+)'$", TOOL, re.M).group(1)
        script = restart_script()
        for running, want in (("watch --status /tmp/oos-boot.status", ["watching", "busy"]),
                              ("install /tmp/u.oosupd --execute", ["busy"])):
            (self.dir / "pidof").write_text("#!/bin/sh\necho 412\n")
            (self.dir / "ps").write_text(f'#!/bin/sh\necho "  412 root     /bin/oos-update {running}"\n')
            for f in ("pidof", "ps"):
                (self.dir / f).chmod(0o755)
            env = dict(os.environ, PATH=f"{self.dir}:{os.environ['PATH']}")
            for text in (busy, re.search(r"^\t(if pidof oos-update;.*fi)$", script, re.M).group(1)):
                p = subprocess.run(["sh", "-c", text], capture_output=True, text=True, env=env)
                self.assertEqual(p.returncode, 3, text)
                self.assertEqual([w for w in p.stdout.split() if not w.isdigit()], want, text)

    def test_no_wait_without_the_boot_id_before(self):
        # a wait tells the new start by its boot id: when it cannot be read before the cut, the old boot could pass for
        # the new one, so nothing is cut
        for power in ("mcu", f"cmd:{self.dir / 'outlet'}"):
            for wait in ("--until-up", "--until-started"):
                rc, out, calls = self.run_tool("cycle", "--wait", "0", wait, power=power, FIRSTID="fail") \
                    if power != "mcu" else self.run_tool("cycle", wait, power=power, FIRSTID="fail")
                self.assertEqual((rc, calls), (2, []), f"{power} {wait}: {out}")
                self.assertIn("boot id", out)

    def test_until_up_shows_a_rollback(self):
        # a start on which oos-update already rolled back is no good start, also before the watcher's verdict
        rc, out, _ = self.run_tool("cycle", "--until-up", power="mcu", VERDICT="rolledback")
        self.assertEqual(rc, 3, out)
        self.assertIn("rolled back", out)

    def test_a_word_alone_does_not_make_a_start_bad(self):
        # `restored` and `failed` in a line that is no failure line of oos-update (a selection put back after a checked
        # flush, a write that was retried): a good start, with either wait
        for wait in ("--until-up", "--until-started"):
            rc, out, _ = self.run_tool("cycle", wait, power="mcu", VERDICT="benign")
            self.assertEqual(rc, 0, f"{wait}: {out}")
            self.assertIn("selection restored", out)

    # What oos-update writes in a start that is not good, as it reaches the verdict (a line of the kernel log, or the
    # notice file), each with the words of its source it stands on: a reworded message fails the test of its source,
    # and a pattern of `judge` that does not match it fails the other.
    BAD = (
        ("Update B failed its first start (oos-ui did not run stable within 180 s). Build A restored: power-cycle the"
         " scope.", "failed its first start ("),
        ("Update failed its first start (a), rollback FAILED: b", "), rollback FAILED: "),
        ("Update on trial did not confirm, rollback FAILED: b", "did not confirm, rollback FAILED: "),
        ("Update rolled back from A to B: it started a second time without having been confirmed. Power-cycle the"
         " scope to start the restored build.", "rolled back from {} to {}: {}"),
        ("start not clean (a); OOS not armed again, the next power-on boots stock", "start not clean ({}); OOS not"),
        ("oos-ui stopped by hand (/tmp/oos-ui.off): start not judged, trial left open (oos-update confirm)",
         "oos-ui stopped by hand (/tmp/oos-ui.off)"),
        ("update reconciliation failed: reading pending recovery: a", "update reconciliation failed: {}"),
        ("Update started by kexec, but /oos is not there: not installed. The next power-on starts the previous build",
         "but /oos is not there: not installed. The next power-on starts the previous build"),
        ("Update started by kexec, but its package did not arrive: not installed",
         "but its package did not arrive: not installed"),
        ("Update B did not finish when started by kexec (its kernel or start-up hung, or the power went off): not"
         " installed", "did not finish when started by kexec (its kernel or start-up hung, or the power went off): not"
         " installed"),
        ("Update B ran when started by kexec, but its install failed: a; the previous build was written back, it"
         " starts at the next power-on", "ran when started by kexec, but its install failed: {}; {}"),
        ("Update B: the kexec start failed (a); nothing installed, restarting", "); nothing installed, restarting"),
        ("Update B: the kexec start failed (a); nothing installed, this build keeps running",
         "); nothing installed, this build keeps running"),
        ("Update B: the FPGA link could not be stopped for the kexec start (a); nothing installed, restarting",
         "could not be stopped for the kexec start ({}); nothing installed, restarting"),
    )
    # and what it writes in a start that is good
    GOOD = (
        ("build B on trial (start 1)", "on trial (start {})"),
        ("build B confirmed (trial passed)", "confirmed (trial passed)"),
        ("persist mode: OOS armed for the next power-on", "persist mode: OOS armed for the next power-on"),
        ("kexec start: not judged, the next power-on is the trial start", "kexec start: not judged"),
        ("build B started by kexec: kernel, card and /oos work; installing it", "started by kexec: kernel, card and"),
        ("reconciled completed kexec install", "reconciled completed kexec install"),
        ("selection restored after a checked flush; one write failed and was retried", None),
    )

    def judged(self, said):
        # `judge` of the tool on its own, with the start-up line the scope ended with
        out = subprocess.run(["sh", "-c", judge_function() + '\njudge "$1"', "sh", said + "\nstart-up: 9.97 end"],
                             capture_output=True, text=True)
        return out.returncode, out.stdout + out.stderr

    def test_every_failure_line_of_oos_update_makes_a_start_bad(self):
        for said, _ in self.BAD:
            rc, out = self.judged("oos-update: " + said)
            self.assertEqual(rc, 3, f"{said!r} is no good start: {out}")
            self.assertIn("the start was not good", out, said)
        for said, _ in self.GOOD:
            rc, out = self.judged("oos-update: " + said)
            self.assertEqual((rc, out.strip()), (0, "oos-update: " + said + "\n  start-up: 9.97 end"), said)

    def test_the_lines_the_judge_knows_are_the_ones_oos_update_writes(self):
        # oos-update and the update library are the source of every line above
        src = "".join(p.read_text() for p in [ROOT / "fpgad" / "src" / "bin" / "oos-update.rs",
                                                *sorted((ROOT / "hal" / "src" / "update").rglob("*.rs"))])
        for said, words in (*self.BAD, *self.GOOD):
            if words:
                self.assertIn(words, src, f"{said!r}: oos-update does not say this any more; change the line here and"
                                          " the phrases of `judge` in tools/bench-power.sh with it")

    def test_a_failed_reconciliation_is_no_good_start(self):
        # the whole wait: with either, the tool ends with exit 3 and shows the line
        said = "update reconciliation failed: reading pending recovery: a"
        for wait in ("--until-up", "--until-started"):
            rc, out, _ = self.run_tool("cycle", wait, power="mcu", VERDICT="said", SAID=said)
            self.assertEqual(rc, 3, f"{wait}: {out}")
            self.assertIn(said, out)

    def test_a_restart_not_known_to_be_sent(self):
        # the session ended after `closed` and before `sent`: the tool does not know whether the frame went. Without a
        # wait it says how to tell, with the boot id from before; with one, the boot id of the wait settles it
        rc, out, calls = self.run_tool("cycle", power="mcu", MCU="closedonly")
        self.assertEqual((rc, calls), (2, []), out)
        self.assertIn("not known whether the restart was sent", out)
        self.assertIn("boot id was old", out)
        self.assertIn("/proc/sys/kernel/random/boot_id", out)
        rc, out, calls = self.run_tool("cycle", power="mcu", MCU="closedonly", FIRSTID="fail")
        self.assertEqual((rc, calls), (2, []), out)
        self.assertIn("/proc/uptime", out, "no boot id from before: the uptime tells")
        rc, out, calls = self.run_tool("cycle", "--until-up", power="mcu", MCU="closedcut")
        self.assertEqual((rc, calls), (0, ["restart"]), "the power went: the wait finds the new start: " + out)
        self.assertIn("not known yet", out)
        self.assertRegex(out, r"(?m)^ready +\d+ s", out)
        rc, out, calls = self.run_tool("cycle", "--until-started", "--timeout", "4", power="mcu", MCU="closedonly")
        self.assertEqual((rc, calls), (1, []), "no restart: the old boot stays, the wait ends without a start: " + out)
        self.assertIn("still waiting for: down", out)
        self.assertIn("read-only", out, "no restart: the card may not have been made writable again")

    def test_until_started_needs_a_verdict(self):
        # no answer, or no start-up line, after the watcher ended: the start is not known to be good
        for verdict in ("empty", "down"):
            rc, out, _ = self.run_tool("cycle", "--until-started", power="mcu", VERDICT=verdict)
            self.assertEqual(rc, 3, f"{verdict}: {out}")
            self.assertIn("could not be judged", out)

    def test_until_started_gives_up(self):
        rc, out, _ = self.run_tool("cycle", "--until-started", "--timeout", "3", power="mcu", NEWID="never")
        self.assertEqual(rc, 1, out)
        self.assertIn("still waiting", out)
        # the new boot answers at once, so the wait reaches `done` long before the time runs out on any computer
        rc, out, _ = self.run_tool("cycle", "--until-started", "--timeout", "10", power="mcu", WATCH="never",
                                   NEWID="now")
        self.assertEqual(rc, 1, "a start whose watcher was never seen is not done: " + out)
        self.assertIn("watcher", out)
        self.assertEqual(self.run_tool("cycle", "--timeout", "x", power="mcu")[0], 2)

    def test_the_lock_goes_when_the_tool_ends(self):
        # the lock session's input is the tool's FIFO: the tool's end closes it, and the scope lets the lock go
        released = self.dir / "released"
        rc, out, calls = self.run_tool("off", power=f"cmd:{self.dir / 'outlet'}")
        self.assertEqual((rc, calls), (0, ["outlet", "off"]), out)
        end = time.monotonic() + HANG
        while not released.exists() and time.monotonic() < end:
            time.sleep(0.05)
        self.assertTrue(released.exists(), "the lock session's input was not closed when the tool ended")

    def test_the_lock_outlasts_the_wait(self):
        # the scope lets the lock go at the end of the session's input, and at the latest a minute after the wait: so
        # it is held while a cycle waits, and a bench computer that vanished does not keep it for ever
        # a stand-in sleep skips the long off time of the cycle (no test waits 2 minutes)
        real = shutil.which("sleep")
        (self.dir / "sleep").write_text(f'#!/bin/sh\ncase $1 in [0-9][0-9][0-9]*) exit 0 ;; esac\nexec {real} "$@"\n')
        (self.dir / "sleep").chmod(0o755)
        for args, bound in ((("cycle", "--wait", "121"), 181), (("cycle", "--wait", "300"), 360), (("off",), 90)):
            rc, out, _ = self.run_tool(*args, power=f"cmd:{self.dir / 'outlet'}")
            self.assertEqual(rc, 0, out)
            self.assertIn(f"read -t {bound} ", (self.dir / "lockcmd").read_text(), args)

    def test_the_restart_script(self):
        # the script the scope runs for the mcu restart, run here with stand-ins for the board file, the MCU's port and
        # oos-data-close: the frame is panel.rs's RESTART, sent between close and reopen; another board gets nothing
        board, tty, order = self.dir / "oos-board", self.dir / "ttyS0", self.dir / "order"
        close = self.dir / "oos-data-close"
        close.write_text(f'#!/bin/sh\necho "$1 $(wc -c < {tty} | tr -d " ")" >> {order}\necho "oos-data-close: $1"\n'
                         f'[ "$1" != reopen ] || [ ! -f {self.dir / "noreopen"} ]\n')
        close.chmod(0o755)
        update = self.dir / "oos-update"
        update.write_text(f'#!/bin/sh\n[ "$1 $2" = "status --quick" ] || exit 9\n'
                          f'if [ -f {self.dir / "krnl"} ]; then\n'
                          f'echo "boot magic   KRNL (next power-on: stock Android)"\n'
                          f'else echo "boot magic   OOSK (next power-on: OOS)"; fi\n'
                          # as images before #735: more lines follow, and a closed reader is a panic on stderr
                          f'sleep 0.2; echo "layout       ok" || echo "panicked: Broken pipe" >&2\n')
        update.chmod(0o755)
        lock = self.dir / "state.lock"
        lock.touch()
        script = (restart_script().replace("/oos/update/state.lock", str(lock))
                  .replace("/etc/oos-board", str(board)).replace("/dev/ttyS0", str(tty))
                  .replace("/bin/oos-data-close", str(close)).replace("/bin/oos-update", str(update))
                  .replace("sleep 3", "sleep 0").replace("timeout 10 ", "")  # macOS has no timeout
                  .replace("pidof oos-update", NOT_HERE))
        if not shutil.which("flock"):  # nor flock: test_the_lock_is_the_shells_alone takes the lock for real
            script = script.replace("flock -n 9", "true")
        for kind, rc_want in (("OOS_BOARD=dho\n", 5), ("OOS_BOARD=mho\n", 4), ("krnl", 8), ("noreopen", 7),
                              ("tostock", 5), ("nowrite", 9)):
            run = script
            if kind == "tostock":  # the tool's first line with --to-stock: the KRNL selection does not stop it
                (self.dir / "krnl").touch()
                run = "to_stock=1\n" + script
            elif kind == "nowrite":
                run = script.replace(str(tty), str(self.dir))  # a directory: the write fails
            elif kind in ("krnl", "noreopen"):
                (self.dir / kind).touch()
            if kind not in ("OOS_BOARD=dho\n", "OOS_BOARD=mho\n"):
                kind = "OOS_BOARD=dho\n"
            board.write_text(kind)
            tty.write_bytes(b"")
            order.unlink(missing_ok=True)
            p = subprocess.run(["sh", "-s"], input=run, capture_output=True, text=True)
            self.assertEqual(p.returncode, rc_want, p.stdout + p.stderr)
            self.assertNotIn("Broken pipe", p.stderr, "the next-boot check reads all of oos-update's answer")
            if rc_want == 5:
                self.assertEqual(tty.read_bytes(), RESTART)
                self.assertEqual(order.read_text().split("\n")[:2], ["close 0", "reopen 5"])
                self.assertEqual([w for w in p.stdout.split() if w in ("closed", "sent")], ["closed", "sent"])
            elif rc_want == 9:
                self.assertEqual(order.read_text().split("\n")[:2], ["close 0", "reopen 0"], "the card writable again")
                self.assertIn("could not be written", p.stdout)
            elif rc_want == 7:
                self.assertEqual(tty.read_bytes(), RESTART)
                self.assertIn("could not be made writable again", p.stdout)
            else:
                self.assertEqual((tty.read_bytes(), order.exists()), (b"", False), f"exit {rc_want}: nothing sent")
            for marker in ("krnl", "noreopen"):
                (self.dir / marker).unlink(missing_ok=True)

    def test_the_restart_script_is_read_whole(self):
        # sh -s reads its script while it runs: a session that drops after the card was closed must not cut the script
        # off. So the script ignores the session's end (HUP, PIPE) and holds everything in one function called last,
        # which the shell has read whole before it runs any of it.
        lines = [x for x in restart_script().splitlines() if x.strip()]
        self.assertEqual(lines[0], "trap '' HUP PIPE")
        m = re.fullmatch(r"(\w+)\(\) \{", lines[1])
        self.assertTrue(m, lines[1])
        self.assertEqual((lines[-2], lines[-1]), ("}", m.group(1)))

    def test_the_scope_has_what_the_commands_run(self):
        # the commands the tool sends over SSH (`NAME_cmd="..."` / `NAME_cmd='...'`, the script `restart_sh`) are not
        # seen by tools/busybox-applets.py: every command word of them, and of the shell command flock runs, is in the
        # image's busybox (`-name` in rootfs/busybox.applets is left out) or is one of the image's own programs.
        spec = importlib.util.spec_from_file_location("busybox_applets", ROOT / "tools" / "busybox-applets.py")
        reader = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(reader)
        keep, _ = reader.applets(str(ROOT))
        progs = {f"/bin/{p.name}" for d in [ROOT / "rootfs" / "initramfs" / "bin", *ROOT.glob("rootfs/board/*/bin")]
                 for p in d.iterdir()}
        progs |= {f"/bin/{p.stem}" for p in (ROOT / "fpgad" / "src" / "bin").glob("*.rs")}  # oos-update, built
        cmds = dict((m.group(1), m.group(3)) for m in re.finditer(r"^(\w+_cmd)=([\"'])(.+)\2$", TOOL, re.M))
        names = {"lock_cmd", "busy_cmd", "mcu_cmd", "next_cmd", "probe_cmd", "id_cmd", "verdict_cmd", "startup_cmd",
                 "ready_cmd"}
        self.assertTrue(names <= set(cmds),
                        sorted(cmds))
        cmds["restart_sh"] = restart_script()
        for name, cmd in cmds.items():
            shell = reader.Shell(cmd)
            words = [w for _, w in shell.calls if w not in shell.functions]
            for inner in re.findall(r"-c '([^']*)'", cmd):  # the text of a `-c '...'`, if a command has one
                words += [w for _, w in reader.Shell(inner).calls]
            if "flock" in words:
                words.append("sh")
            missing = sorted({w for w in words if w not in keep and w not in SHELL_BUILTINS and w not in progs})
            self.assertEqual(missing, [], f"{name}: the scope's busybox has none of these, the command cannot run")
        self.assertIn("flock", [w for _, w in reader.Shell(cmds["lock_cmd"]).calls])

    @unittest.skipUnless(shutil.which("flock") and shutil.which("pidof") and a_shell_with_read_t()[0],
                         "needs flock, pidof and a shell with read -t on this computer")
    def test_the_lock_ends_with_the_session(self):
        # the scope runs lock_cmd until its input ends: the tool's end closes the session, and the lock goes at once.
        # Only the shell holds it: a program the check starts, and that leaves a process behind (as busybox timeout
        # does for up to a second), does not keep it; and a refusal (exit 8) lets it go at once too.
        cmd = re.search(r'^lock_cmd="(.+)"$', TOOL, re.M).group(1)
        lock = self.dir / "state.lock"
        lock.touch()
        sh, args = a_shell_with_read_t()
        update = self.dir / "oos-update"
        nxt = re.search(r"^next_cmd='(.+)'$", TOOL, re.M).group(1).replace("/bin/oos-update", str(update))
        nxt = nxt.replace("timeout 10 ", "")  # macOS has no timeout
        busy = re.search(r"^busy_cmd='(.+)'$", TOOL, re.M).group(1).replace("pidof oos-update", NOT_HERE)
        cmd = (cmd.replace("$lock", str(lock)).replace("$bound", "90").replace("$busy_cmd", busy)
               .replace("$next_cmd", nxt))
        for magic, rc_want in (("OOSK (next power-on: OOS)", None), ("KRNL (next power-on: stock Android)", 8)):
            update.write_text(f'#!/bin/sh\n{self.lingering()}echo "boot magic   {magic}"\n')
            update.chmod(0o755)
            p = subprocess.Popen([sh, *args, "-c", cmd], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            if rc_want is None:
                self.assertEqual(p.stdout.readline().strip(), "held")
                self.assertNotEqual(subprocess.run(["flock", "-n", str(lock), "true"]).returncode, 0, "held")
                p.stdin.close()
            rc = p.wait(timeout=HANG)
            if rc_want:
                self.assertEqual(rc, rc_want, "a refusal")
            self.assertEqual(subprocess.run(["flock", "-n", str(lock), "true"]).returncode, 0,
                             f"{magic}: free at once after the end, although the check's child still runs")

    @unittest.skipUnless(shutil.which("flock") and shutil.which("pidof"), "needs flock and pidof on this computer")
    def test_the_lock_is_the_shells_alone(self):
        # the restart script holds the update lock in its own shell; oos-data-close, which may leave a process behind,
        # does not get it, so the lock goes when the script ends (here: no cut, exit 5)
        lock, board, tty, order = (self.dir / n for n in ("state.lock", "oos-board", "ttyS0", "order"))
        lock.touch()
        board.write_text("OOS_BOARD=dho\n")
        close, update = self.dir / "oos-data-close", self.dir / "oos-update"
        close.write_text(f'#!/bin/sh\n{self.lingering()}'
                         f'flock -n {lock} true && echo "free during $1" >> {order} ||\n'
                         f'echo "held during $1" >> {order}\n')
        update.write_text('#!/bin/sh\necho "boot magic   OOSK (next power-on: OOS)"\n')
        for f in (close, update):
            f.chmod(0o755)
        script = (restart_script().replace("/oos/update/state.lock", str(lock)).replace("/etc/oos-board", str(board))
                  .replace("/dev/ttyS0", str(tty)).replace("/bin/oos-data-close", str(close))
                  .replace("/bin/oos-update", str(update)).replace("sleep 3", "sleep 0").replace("timeout 10 ", "")
                  .replace("pidof oos-update", NOT_HERE))
        p = subprocess.run(["sh", "-s"], input=script, capture_output=True, text=True, timeout=HANG)
        self.assertEqual(p.returncode, 5, p.stdout + p.stderr)
        self.assertEqual(order.read_text().split("\n")[:2], ["held during close", "held during reopen"])
        self.assertEqual(subprocess.run(["flock", "-n", str(lock), "true"]).returncode, 0,
                         "free at once after the script, although oos-data-close's children still run")
        # no lock file: exit 1, as for a lock that is taken, whichever shell runs it (dash would exit 2 on the open)
        lock.unlink()
        for shell in [s for s in ("sh", "dash", "bash") if shutil.which(s)]:
            p = subprocess.run([shell, "-s"], input=script, capture_output=True, text=True, timeout=HANG)
            self.assertEqual(p.returncode, 1, f"{shell}: {p.stdout} {p.stderr}")

if __name__ == "__main__":
    unittest.main()
