# SPDX-License-Identifier: GPL-2.0-or-later
"""Host install aliases are checked by opened-object type, never by path spelling."""
import contextlib
import importlib.util
import io
import os
import plistlib
import stat
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

SPEC = importlib.util.spec_from_file_location("cardio", Path(__file__).resolve().parents[2] / "boot/cardio.py")
cardio = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(cardio)


class CardIdentity(unittest.TestCase):
    def test_reader_rule_accepts_internal_sd_but_not_fixed_disks(self):
        for removable, sd, size, allowed in [(False, True, 8, True), (True, False, 8, True),
                                              (False, False, 8, False), (False, True, 129, False),
                                              (True, False, 0, False)]:
            self.assertEqual(cardio.reader_allowed(removable, sd, size * 1024**3), allowed)

    def test_macos_diskutil_whole_disk_and_partition_identity(self):
        for internal, bus, whole, path, allowed in [
                (False, "USB", True, "/dev/rdisk9", True),
                (True, "Secure Digital", True, "/dev/disk9", True),
                (True, "USB", True, "/dev/disk9", False),
                (False, "USB", False, "/dev/disk9", False),
                (False, "USB", True, "/dev/disk9s1", False)]:
            with self.subTest(internal=internal, bus=bus, whole=whole, path=path):
                info = {"WholeDisk": whole, "Internal": internal, "BusProtocol": bus, "TotalSize": 8 * 1024**3}
                meta = mock.Mock(st_mode=stat.S_IFCHR, st_rdev=123)
                with mock.patch.object(cardio.sys, "platform", "darwin"), \
                        mock.patch.object(cardio.os, "fstat", return_value=meta), \
                        mock.patch.object(cardio.os, "stat", return_value=meta), \
                        mock.patch.object(cardio.os.path, "realpath", return_value=path), \
                        mock.patch.object(cardio.subprocess, "check_output", return_value=plistlib.dumps(info)):
                    if allowed:
                        cardio.validate(mock.Mock(), path)
                    else:
                        with self.assertRaisesRegex(ValueError, "whole external"):
                            cardio.validate(mock.Mock(), path)

    def test_linux_partition_without_reader_attributes_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            node = Path(d)
            (node / "partition").write_text("1\n")
            with mock.patch.object(cardio.sys, "platform", "linux"), \
                    mock.patch.object(cardio.os, "fstat", return_value=mock.Mock(
                        st_mode=stat.S_IFBLK, st_rdev=os.makedev(8, 1))), \
                    mock.patch.object(cardio, "Path", return_value=node):
                with self.assertRaisesRegex(ValueError, "target must be a whole removable or SD card"):
                    cardio.validate(mock.Mock(), "/dev/card-partition")

    def test_character_device_alias_is_not_a_card_file(self):
        with tempfile.TemporaryDirectory() as d:
            alias = Path(d) / "card"
            alias.symlink_to("/dev/null")
            with self.assertRaises(ValueError):
                cardio.open_card(alias, "r+b")

    def test_regular_image_alias_remains_supported(self):
        with tempfile.TemporaryDirectory() as d:
            image = Path(d) / "image"
            image.write_bytes(b"test")
            alias = Path(d) / "card"
            alias.symlink_to(image)
            with cardio.open_card(alias, "r+b") as f:
                self.assertEqual(f.read(), b"test")

    def test_boot_tools_validate_each_open(self):
        boot = Path(__file__).resolve().parents[2] / "boot"
        sys.path.insert(0, str(boot))
        self.addCleanup(sys.path.remove, str(boot))
        for name, action in [("switch", "stock"), ("bcb", "show")]:
            spec = importlib.util.spec_from_file_location(name, boot / f"{name}.py")
            script = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(script)
            with tempfile.TemporaryDirectory() as d:
                image = Path(d) / "image"
                with image.open("wb") as f:
                    if name == "switch":
                        f.seek(script.PARM_LBA * 512)
                        f.write(("PARM " + script.BOARD["OOS_PARM_MARKS"]).encode().ljust(1024, b"\0"))
                        f.seek(script.BOOT_LBA * 512)
                        f.write(b"OOSK".ljust(512, b"\0"))
                    else:
                        f.seek((script.MISC_LBA + script.CMD_OFFSET_SECTORS) * 512)
                        f.write(b"boot-recovery".ljust(512, b"\0"))
                alias = Path(d) / "card"
                alias.symlink_to(image)
                original = image.read_bytes()
                modes = []

                def refuse(path, mode):
                    self.assertEqual(Path(path), alias)
                    modes.append(mode)
                    raise ValueError("injected identity refusal")

                cases = [([], "rb")]
                if name == "switch":
                    cases.append((["--execute"], "r+b"))
                for options, mode in cases:
                    with self.subTest(script=name, mode=mode):
                        modes.clear()
                        with mock.patch.object(script, "open_card", side_effect=refuse), \
                                mock.patch.object(sys, "argv", [name, action, str(alias), *options]), \
                                contextlib.redirect_stdout(io.StringIO()):
                            with self.assertRaisesRegex(ValueError, "identity refusal"):
                                script.main()
                        self.assertEqual(modes, [mode])
                        self.assertEqual(image.read_bytes(), original)
