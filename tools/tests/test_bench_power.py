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
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# words of the commands sent to the scope that the shell itself runs, not busybox
SHELL_BUILTINS = {"exit", "read"}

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
# - the lock: a scope that is down (exit 255), whose update lock is taken (exit 1), where an oos-update runs (busy,
#   exit 3), or that holds its lock for the cut (held, until it is ended)
# - the MCU restart: logged; the power goes (the session drops, 255; the time in $STATE/restarted), or MCU=stays (no
#   cut, exit 5), or MCU=other (not a dho board, exit 4)
# - the boot id: `old` until 2 s after a restart (nothing answers in between), then `new`; NEWID=never keeps `old`
# - the probe of the start: uptime 40 s, no watcher, its last line
SSH = r'''#!/bin/sh
for a; do cmd=$a; done
[ "${SCOPE:-idle}" != down ] || exit 255
case $cmd in
*flock*)
	case ${SCOPE:-idle} in
	locked) exit 1 ;;
	busy) echo 412; echo busy; exit 3 ;;
	esac
	echo held
	exec sleep 30 ;;
*ttyS0*)
	echo restart >> "$LOG"
	case ${MCU:-cuts} in
	stays) echo "not restarted"; exit 5 ;;
	other) echo "not a dho board"; exit 4 ;;
	esac
	date +%s > "$STATE/restarted"
	exit 255 ;;
*boot_id*)
	if [ -f "$STATE/restarted" ] && [ "${NEWID:-}" != never ]; then
		[ "$(date +%s)" -ge $(($(cat "$STATE/restarted") + 2)) ] || exit 255
		echo new
	else
		echo old
	fi ;;
*uptime*) echo "40 0 oos-update: persist mode: OOS armed for the next power-on" ;;
esac
'''
# the program of `cmd:`: logs what it was asked; `on` starts the scope stand-in anew (see SSH)
OUTLET = r'''#!/bin/sh
echo "outlet $1" >> "$LOG"
[ "$1" != status ] || echo on
[ "$1" != on ] || date +%s > "$STATE/restarted"
'''


class BenchPower(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="oos-power-"))
        self.addCleanup(shutil.rmtree, self.dir)
        for name, text in (("curl", CURL), ("ssh", SSH), ("outlet", OUTLET)):
            p = self.dir / name
            p.write_text(text)
            p.chmod(p.stat().st_mode | stat.S_IXUSR)
        self.log = self.dir / "log"

    def run_tool(self, *args, power="shelly:plug", scope="scope", **env):
        e = dict(os.environ, PATH=f"{self.dir}:{os.environ['PATH']}", LOG=str(self.log), OOS_POWER=power,
                 STATE=str(self.dir))
        (self.dir / "restarted").unlink(missing_ok=True)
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
        self.assertEqual((rc, calls), (0, ["http://plug/rpc/Switch.Set?id=0&on=false"]), "--force: a scope that is down")
        rc, _, calls = self.run_tool("on", SCOPE="down")
        self.assertEqual(rc, 0, "switching on asks nobody")

    def test_wrong_use(self):
        self.assertEqual(self.run_tool("status", power="")[0], 2)
        self.assertEqual(self.run_tool("status", power="zigbee:x")[0], 2)
        self.assertEqual(self.run_tool("cycle", "--wait", "x")[0], 2)
        self.assertEqual(self.run_tool("reboot")[0], 2)

    def test_mcu_cycle_restarts_the_scope_after_taking_the_lock(self):
        rc, out, calls = self.run_tool("cycle", power="mcu")
        self.assertEqual((rc, calls), (0, ["restart"]), out)
        rc, out, _ = self.run_tool("status", power="mcu")
        self.assertEqual((rc, out.strip()), (0, "on"))
        rc, out, _ = self.run_tool("status", power="mcu", SCOPE="down")
        self.assertEqual((rc, out.strip()), (0, "off"))

    def test_mcu_refusals(self):
        # off could not be undone from here, on has nothing to switch, and the cut keeps the rules of ADR 0070
        for args, env in ((("off",), {}), (("on",), {}), (("cycle",), {"SCOPE": "locked"}),
                          (("cycle",), {"SCOPE": "busy"}), (("cycle",), {"SCOPE": "down"}),
                          (("cycle", "--force"), {"SCOPE": "down"})):
            rc, out, calls = self.run_tool(*args, power="mcu", **env)
            self.assertEqual((rc, calls), (2, []), f"{args} {env}: {out}")
        rc, out, calls = self.run_tool("cycle", power="mcu", MCU="stays")
        self.assertEqual((rc, calls), (2, ["restart"]), out)
        self.assertIn("did not cut", out)
        rc, out, _ = self.run_tool("cycle", power="mcu", MCU="other")
        self.assertEqual(rc, 2, out)
        self.assertIn("dho", out)

    def test_until_started_waits_for_the_new_start(self):
        rc, out, calls = self.run_tool("cycle", "--until-started", power="mcu")
        self.assertEqual((rc, calls), (0, ["restart"]), out)
        for stage in ("down", "up", "done"):
            self.assertRegex(out, rf"(?m)^{stage} +\d+ s", out)
        self.assertIn("armed for the next power-on", out)
        rc, out, calls = self.run_tool("cycle", "--wait", "0", "--until-started", power=f"cmd:{self.dir / 'outlet'}")
        self.assertEqual((rc, calls), (0, ["outlet", "off", "outlet", "on"]), out)
        self.assertRegex(out, r"(?m)^done +\d+ s", out)

    def test_until_started_gives_up(self):
        rc, out, _ = self.run_tool("cycle", "--until-started", "--timeout", "3", power="mcu", NEWID="never")
        self.assertEqual(rc, 1, out)
        self.assertIn("still waiting", out)
        self.assertEqual(self.run_tool("cycle", "--timeout", "x", power="mcu")[0], 2)

    def test_the_scope_has_what_the_commands_run(self):
        # the commands the tool sends over SSH (each `NAME_cmd="..."` or `NAME_cmd='...'`) are not seen by
        # tools/busybox-applets.py: every command word of them, and of the shell command flock runs, is in the image's
        # busybox (`-name` in rootfs/busybox.applets is left out). Read with busybox-applets.py's own shell reader.
        spec = importlib.util.spec_from_file_location("busybox_applets", ROOT / "tools" / "busybox-applets.py")
        reader = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(reader)
        keep, _ = reader.applets(str(ROOT))
        # and the image's own programs, called by their path (/bin/oos-data-close)
        progs = {f"/bin/{p.name}" for d in [ROOT / "rootfs" / "initramfs" / "bin", *ROOT.glob("rootfs/board/*/bin")]
                 for p in d.iterdir()}
        tool = (ROOT / "tools" / "bench-power.sh").read_text()
        cmds = dict((m.group(1), m.group(3)) for m in re.finditer(r"^(\w+_cmd)=([\"'])(.+)\2$", tool, re.M))
        self.assertTrue({"lock_cmd", "restart_cmd", "probe_cmd", "id_cmd"} <= set(cmds), sorted(cmds))
        for name, cmd in cmds.items():
            words = [w for _, w in reader.Shell(cmd).calls]
            for inner in re.findall(r"-c '([^']*)'", cmd):  # flock -c runs its command with sh
                words += [w for _, w in reader.Shell(inner).calls] + ["sh"]
            missing = sorted({w for w in words if w not in keep and w not in SHELL_BUILTINS and w not in progs})
            self.assertEqual(missing, [], f"{name}: the scope's busybox has none of these, the command cannot run")
        self.assertIn("flock", [w for _, w in reader.Shell(cmds["lock_cmd"]).calls])

    @unittest.skipUnless(shutil.which("flock") and shutil.which("pidof"), "needs flock and pidof on this computer")
    def test_the_lock_ends_with_the_session(self):
        # the scope runs lock_cmd until its input ends: the tool's end closes the session, and the lock goes at once
        cmd = re.search(r'^lock_cmd="(.+)"$', (ROOT / "tools" / "bench-power.sh").read_text(), re.M).group(1)
        lock = self.dir / "state.lock"
        p = subprocess.Popen(["sh", "-c", cmd.replace("$lock", str(lock))], stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, text=True)
        self.assertEqual(p.stdout.readline().strip(), "held")
        self.assertNotEqual(subprocess.run(["flock", "-n", str(lock), "true"]).returncode, 0, "held while it runs")
        p.stdin.close()
        p.wait(timeout=5)  # it ends (with read's exit code at the end of input), and the lock is free
        self.assertEqual(subprocess.run(["flock", "-n", str(lock), "true"]).returncode, 0, "free after the end")


if __name__ == "__main__":
    unittest.main()
