# SPDX-License-Identifier: GPL-2.0-or-later
"""Host install aliases are checked by opened-object type, never by path spelling."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location("cardio", Path(__file__).resolve().parents[2] / "boot/cardio.py")
cardio = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(cardio)


class CardIdentity(unittest.TestCase):
    def test_reader_rule_accepts_internal_sd_but_not_fixed_disks(self):
        for removable, sd, size, allowed in [(False, True, 8, True), (True, False, 8, True),
                                              (False, False, 8, False), (False, True, 129, False),
                                              (True, False, 0, False)]:
            self.assertEqual(cardio.reader_allowed(removable, sd, size * 1024**3), allowed)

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
