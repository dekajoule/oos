# Copyright (C) 2026 OOS contributors
# SPDX-License-Identifier: GPL-2.0-or-later
"""rootfs/initramfs/bin/oos-conf: which settings files the scripts of the image read (docs/network.md 6). Runs the
script with its absolute paths moved under a temporary root; needs sh and awk."""
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "rootfs/initramfs/bin/oos-conf"
# the paths the script reads, longest first so /etc/oos/system.conf is not taken for /oos/system.conf
PATHS = re.compile(r"(?<![\w/.])(/etc/oos/system\.conf|/tmp/oos-system\.conf|/oos/system\.conf|/oos/setups)")


class OosConf(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.d = Path(self.tmp.name)
        for sub in ("etc/oos", "tmp", "oos", "bin"):
            (self.d / sub).mkdir(parents=True)
        self.script = self.d / "bin/oos-conf"
        self.script.write_text(PATHS.sub(lambda m: str(self.d) + m.group(1), SCRIPT.read_text()))
        self.script.chmod(0o755)

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, name, text):
        (self.d / name).write_text(text)

    def conf(self, *args, env=None):
        environ = {k: v for k, v in os.environ.items() if k != "OOS_CONF_FILES"}
        r = subprocess.run(["sh", str(self.script), *args], capture_output=True, text=True, timeout=30,
                           env=dict(environ, **(env or {})))
        self.assertEqual(r.returncode, 0, r.stderr)
        return r.stdout

    # Break it catches: settings made on the screen while the data partition is not mounted (oos-ui keeps them in
    # /tmp/oos-system.conf), which oos-ssh and oos-firewall never see: SSH stays off with its switch on.
    def test_without_the_data_partition_the_settings_in_ram_count(self):
        self.write("etc/oos/system.conf", "net.allow = 192.0.2.0/24\n")
        self.write("tmp/oos-system.conf", "remote.ssh = on\nnet.allow = 198.51.100.0/24\n")
        self.write("oos/system.conf", "remote.ssh = stale\n")
        self.assertEqual(self.conf("remote.ssh", "off"), "on\n")
        self.assertEqual(self.conf("net.allow"), "198.51.100.0/24\n", "the RAM file wins over the image default")
        self.assertEqual(self.conf("ssh.password", "on"), "on\n")

    # Break it catches: the RAM file read beside or instead of the data partition's file once /oos is mounted.
    def test_with_the_data_partition_only_its_file_counts(self):
        (self.d / "oos/setups").mkdir()
        self.write("etc/oos/system.conf", "net.allow = 192.0.2.0/24\n")
        self.write("oos/system.conf", "remote.ssh = on\n")
        self.write("tmp/oos-system.conf", "remote.ssh = off\nnet.allow = 198.51.100.0/24\n")
        self.assertEqual(self.conf("remote.ssh", "off"), "on\n")
        self.assertEqual(self.conf("net.allow"), "192.0.2.0/24\n")

    # Break it catches: an image default lost when no settings file is there at all.
    def test_the_image_default_without_any_settings_file(self):
        self.write("etc/oos/system.conf", "remote.ssh = on # unit image\n")
        self.assertEqual(self.conf("remote.ssh", "off"), "on\n")
        self.assertEqual(self.conf("net.allow"), "")

    # Break it catches: OOS_CONF_FILES (the host tests' way in) no longer replacing the files the script picks.
    def test_oos_conf_files_names_the_files(self):
        self.write("tmp/oos-system.conf", "remote.ssh = on\n")
        other = self.d / "other.conf"
        other.write_text("remote.ssh = off\n")
        self.assertEqual(self.conf("remote.ssh", env={"OOS_CONF_FILES": str(other)}), "off\n")


if __name__ == "__main__":
    unittest.main()
