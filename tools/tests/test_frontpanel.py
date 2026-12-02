# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""tools/frontpanel.py: how the panel's UART gets its speed on each host system. No serial port is opened."""
import importlib.util
import struct
import unittest
from unittest import mock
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


class OpenPort(unittest.TestCase):
    """open_port() on each system, with the port and its calls replaced: which speed reaches tcsetattr or the ioctl."""

    def run_open(self, platform, b1500000):
        fp = load()
        calls = {}
        attrs = [0, 0, 0, 0, 9600, 9600, []]
        with mock.patch.object(fp.sys, "platform", platform), \
                mock.patch.object(fp.termios, "B1500000", b1500000, create=True), \
                mock.patch.object(fp.os, "open", return_value=7), \
                mock.patch.object(fp.tty, "setraw"), \
                mock.patch.object(fp.termios, "tcgetattr", return_value=attrs), \
                mock.patch.object(fp.termios, "tcsetattr", side_effect=lambda fd, when, a: calls.update(set=list(a))), \
                mock.patch.object(fp.fcntl, "ioctl", side_effect=lambda fd, req, arg: calls.update(ioctl=(req, arg))):
            self.assertEqual(fp.open_port(), 7)
        return fp, calls

    def test_linux_sets_the_constant_through_termios(self):
        _, calls = self.run_open("linux", 0o010012)
        self.assertEqual(calls["set"][4:6], [0o010012, 0o010012])
        self.assertNotIn("ioctl", calls)

    def test_macos_keeps_termios_speed_and_sets_the_rate_by_ioctl(self):
        fp, calls = self.run_open("darwin", None)
        self.assertEqual(calls["set"][4:6], [9600, 9600])
        self.assertEqual(calls["ioctl"], (fp.IOSSIOSPEED, struct.pack("L", 1500000)))

    def test_bsd_sets_the_rate_through_termios(self):
        _, calls = self.run_open("freebsd14", None)
        self.assertEqual(calls["set"][4:6], [1500000, 1500000])
        self.assertNotIn("ioctl", calls)


if __name__ == "__main__":
    unittest.main()
