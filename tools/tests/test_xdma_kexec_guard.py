# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""rootfs/board/dho/bin/oos-fpga-up: the xdma.ko parameters it loads, from `xdma.params` and the kernel command line.
A kernel started by kexec polls whatever the setting says. The same cases as fpgad's
`a_kexec_start_polls_whatever_the_setting`. Runs the parameter part of the script with a fake oos-conf; needs sh."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "rootfs/board/dho/bin/oos-fpga-up"

# setting, parameters of an ordinary start, parameters of a start by kexec
CASES = [
    ("", "poll_mode=1 c2h_timeout=1", "poll_mode=1 c2h_timeout=1"),
    ("poll_mode=0", "poll_mode=0 c2h_timeout=1", "poll_mode=1 c2h_timeout=1"),
    ("poll_mode=0 interrupt_mode=1", "poll_mode=0 interrupt_mode=1 c2h_timeout=1", "poll_mode=1 c2h_timeout=1"),
    ("interrupt_mode=2 h2c_timeout=3", "interrupt_mode=2 h2c_timeout=3 c2h_timeout=1",
     "poll_mode=1 h2c_timeout=3 c2h_timeout=1"),
    ("c2h_timeout=10", "c2h_timeout=10", "poll_mode=1 c2h_timeout=10"),
    ("poll_mode=1 c2h_timeout=4", "poll_mode=1 c2h_timeout=4", "poll_mode=1 c2h_timeout=4"),
    ("poll_mode=7", "poll_mode=1 c2h_timeout=1", "poll_mode=1 c2h_timeout=1"),
]
KEXEC = ["oos.kexec=install", "console=ttyFIQ0 oos.kexec=install,staged root=/dev/ram", "oos.kexec=other"]
ORDINARY = ["", "console=ttyFIQ0 root=/dev/ram", "x.oos.kexec=install", "oos.kexec"]


class XdmaKexecGuard(unittest.TestCase):
    def loaded(self, setting, cmdline):
        source = SCRIPT.read_text()
        start = source.index("p=$(/bin/oos-conf xdma.params")
        end = source.index('echo "insmod xdma.ko $p"')
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            conf = d / "oos-conf"
            conf.write_text(f"#!/bin/sh\nprintf '%s\\n' '{setting}'\n")
            conf.chmod(0o755)
            (d / "cmdline").write_text(cmdline + "\n")
            part = source[start:end].replace("/bin/oos-conf", str(conf)) + 'echo "LOAD $p"\n'
            r = subprocess.run(["sh", "-c", part], capture_output=True, text=True, timeout=30,
                               env=dict(os.environ, OOS_PROC=str(d)))
            self.assertEqual(r.returncode, 0, r.stderr)
            return [line[5:] for line in r.stdout.splitlines() if line.startswith("LOAD ")][-1], r.stdout

    # Break it catches: a kernel started by kexec that loads xdma with interrupt completion (also through the driver's
    # own poll_mode=0 when the setting names none), a lookalike word taken for a kexec start, or an ordinary start that
    # loses the setting.
    def test_a_kexec_start_polls_whatever_the_setting(self):
        for setting, ordinary, kexec in CASES:
            for cmdline in ORDINARY:
                with self.subTest(setting=setting, cmdline=cmdline):
                    self.assertEqual(self.loaded(setting, cmdline)[0], ordinary)
            for cmdline in KEXEC:
                with self.subTest(setting=setting, cmdline=cmdline):
                    got, out = self.loaded(setting, cmdline)
                    self.assertEqual(got, kexec)
                    # an override is said; parameters that already poll need no word
                    self.assertEqual("started by kexec" in out, kexec != ordinary, out)


if __name__ == "__main__":
    unittest.main()
