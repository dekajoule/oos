# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""tools/frontpanel.py: how the panel's UART gets its speed on each host system. No serial port is opened."""
import importlib.util
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def load():
    spec = importlib.util.spec_from_file_location("frontpanel", ROOT / "tools" / "frontpanel.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class SpeedPlan(unittest.TestCase):
    def setUp(self):
        self.fp = load()

    def test_linux_takes_termios_constant_or_its_octal_value(self):
        self.assertEqual(self.fp.speed_plan("linux", 0o010012), ("termios", 0o010012))
        self.assertEqual(self.fp.speed_plan("linux", None), ("termios", 0o010012))

    def test_macos_sets_the_rate_through_the_ioctl(self):
        self.assertEqual(self.fp.speed_plan("darwin", None), ("ioctl", None))
        self.assertEqual(self.fp.IOSSIOSPEED, 0x80085402)

    def test_bsds_take_the_rate_itself(self):
        for name in ("freebsd14", "openbsd7", "netbsd10", "dragonfly6"):
            self.assertEqual(self.fp.speed_plan(name, None), ("termios", 1500000), name)

    def test_other_systems_stop_with_a_clear_error(self):
        with self.assertRaisesRegex(ValueError, "1500000 baud on sunos5"):
            self.fp.speed_plan("sunos5", None)


if __name__ == "__main__":
    unittest.main()
