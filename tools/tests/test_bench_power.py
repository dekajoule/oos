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
# words of the lock command that the shell itself runs, not busybox
SHELL_BUILTINS = {"exit"}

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
# ssh ... COMMAND: a scope that is down (exit 255), whose update lock is taken (exit 1), where an oos-update runs
# (busy, exit 3), or that holds its lock for the cut (held, until it is ended)
SSH = r'''#!/bin/sh
case ${SCOPE:-idle} in
down) exit 255 ;;
locked) exit 1 ;;
busy) echo 412; echo busy; exit 3 ;;
esac
echo held
exec sleep 30
'''
# the program of `cmd:`: logs what it was asked
OUTLET = r'''#!/bin/sh
echo "outlet $1" >> "$LOG"
[ "$1" != status ] || echo on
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
        e = dict(os.environ, PATH=f"{self.dir}:{os.environ['PATH']}", LOG=str(self.log), OOS_POWER=power)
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

    def test_the_scope_has_what_the_lock_runs(self):
        # the lock is taken by a command the tool sends over SSH (`lock_cmd`), which tools/busybox-applets.py does not
        # see: every command word of it, and of the shell command flock runs, is in the image's busybox (`-name` in
        # rootfs/busybox.applets is left out). Read with busybox-applets.py's own shell reader.
        spec = importlib.util.spec_from_file_location("busybox_applets", ROOT / "tools" / "busybox-applets.py")
        reader = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(reader)
        keep, _ = reader.applets(str(ROOT))
        found = re.search(r'^lock_cmd="(.+)"$', (ROOT / "tools" / "bench-power.sh").read_text(), re.M)
        self.assertIsNotNone(found, "bench-power.sh has no line lock_cmd=\"...\"")
        outer = found.group(1)
        inner = re.search(r"-c '([^']*)'", outer)
        self.assertIsNotNone(inner, "the lock command runs no `-c '...'`")
        words = [w for _, w in reader.Shell(outer).calls + reader.Shell(inner.group(1)).calls] + ["sh"]  # flock -c
        self.assertIn("flock", words)
        missing = sorted({w for w in words if w not in keep and w not in SHELL_BUILTINS})
        self.assertEqual(missing, [], "the scope's busybox has none of these, the lock command cannot run")


if __name__ == "__main__":
    unittest.main()
