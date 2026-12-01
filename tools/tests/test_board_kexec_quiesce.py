# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""rootfs/board/dho/bin/oos-board kexec-quiesce: the FPGA's drivers and the PCIe host driver unloaded in order, PERST
driven low, and an exit of 1 naming what stays loaded (oos-update then refuses the kexec start). Fake rmmod, lsmod and
GPIO sysfs; needs sh and awk."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BOARD = ROOT / "rootfs/board/dho/bin/oos-board"
MODULES = ["xdma", "oosfpga", "pcierockchiphost"]


class KexecQuiesce(unittest.TestCase):
    def run_board(self, stuck=(), chip=True, command="kexec-quiesce"):
        with tempfile.TemporaryDirectory() as d:
            d = Path(d)
            bin_ = d / "bin"
            bin_.mkdir()
            state = d / "loaded"
            state.write_text("".join(f"{m} 1 0\n" for m in MODULES + ["edt_ft5x06"]))
            calls = d / "calls"
            (bin_ / "rmmod").write_text(
                "#!/bin/sh\n"
                f'echo "$1" >> "{calls}"\n'
                f'case " {" ".join(stuck)} " in *" $1 "*) exit 1;; esac\n'
                f'grep -v "^$1 " "{state}" > "{state}.n"; mv "{state}.n" "{state}"\n')
            (bin_ / "lsmod").write_text(f'#!/bin/sh\necho "Module Size Used"\ncat "{state}"\n')
            for f in ("rmmod", "lsmod"):
                (bin_ / f).chmod(0o755)
            sys_ = d / "sys"
            gpio = sys_ / "class/gpio"
            gpio.mkdir(parents=True)
            (gpio / "export").write_text("")
            if chip:
                c = gpio / "gpiochip64"
                c.mkdir()
                (c / "label").write_text("gpio2\n")
                (c / "base").write_text("64\n")
                (gpio / "gpio82").mkdir()
            env = dict(os.environ, PATH=f"{bin_}:{os.environ['PATH']}", OOS_SYS=str(sys_))
            r = subprocess.run(["sh", str(BOARD), command], env=env, capture_output=True, text=True,
                               timeout=30)
            direction = gpio / "gpio82/direction"
            return (r, calls.read_text().split() if calls.exists() else [],
                    direction.read_text().strip() if direction.exists() else None)

    def test_capability_probe_does_not_touch_the_hardware(self):
        r, calls, perst = self.run_board(command="has-kexec-quiesce")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(calls, [])
        self.assertIsNone(perst)

    # Break it catches: a kexec start with an FPGA driver still bound, the host driver unloaded before the endpoint
    # drivers, or PERST left high while the next kernel reloads the FPGA.
    def test_unloads_in_order_and_holds_perst_low(self):
        r, calls, perst = self.run_board()
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(calls, MODULES)
        self.assertEqual(perst, "low")

    # Break it catches: a module that stays loaded going unnoticed, so the kexec start runs behind a bound endpoint.
    def test_a_module_that_stays_refuses(self):
        r, calls, _ = self.run_board(stuck=("xdma",))
        self.assertEqual(r.returncode, 1)
        self.assertIn("still loaded: xdma", r.stderr)
        self.assertEqual(calls, MODULES)

    # Break it catches: a missing PERST line taken as success without a word, or as a reason to refuse.
    def test_perst_not_found_is_reported_not_fatal(self):
        r, _, perst = self.run_board(chip=False)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("PERST", r.stderr)
        self.assertIsNone(perst)


if __name__ == "__main__":
    unittest.main()
