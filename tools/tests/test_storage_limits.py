# SPDX-License-Identifier: GPL-2.0-or-later
"""The host raw writer refuses forbidden areas before touching storage."""
from pathlib import Path
import io
import tempfile
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "boot"))
import boardconf
import cardio


class SectorFile:
    """A real file with the transfer constraints of a raw 512-byte card device."""
    def __init__(self, file):
        self.file = file

    def fileno(self):
        return self.file.fileno()

    def seek(self, offset):
        assert offset % 512 == 0, "unaligned seek"
        return self.file.seek(offset)

    def read(self, size):
        assert size % 512 == 0, "unaligned read"
        return self.file.read(size)

    def write(self, data):
        assert len(data) % 512 == 0, "unaligned write"
        return self.file.write(data)


class StorageLimits(unittest.TestCase):
    def test_selector_updates_preserve_the_rest_of_each_sector(self):
        board = boardconf.load()
        with tempfile.TemporaryFile(buffering=0) as file:
            end = (int(board["OOS_BACKUP_LBA"]) + 1) * 512
            file.truncate(end)
            file.seek(int(board["OOS_PARM_LBA"]) * 512)
            file.write(("PARM " + board["OOS_PARM_MARKS"]).encode().ljust(1024, b"\0"))
            for area, key in [("boot", "OOS_BOOT_LBA"), ("fallback-selector", "OOS_BACKUP_LBA")]:
                offset = int(board[key]) * 512
                file.seek(offset)
                file.write(b"OOSK" + b"s" * 508)
                cardio.write_checked(SectorFile(file), area, offset, b"KRNL", board)
                file.seek(offset)
                self.assertEqual(file.read(512), b"KRNL" + b"s" * 508)

    def test_forbidden_ranges_leave_image_untouched(self):
        board = boardconf.load()
        for area, off, data in [("misc", 0, b"x"), ("boot", int(board["OOS_BOOT_LBA"]) * 512, b"KRNLx"),
                                ("recovery", 0, b"x"), ("fallback", 2**64, b"x")]:
            image = io.BytesIO(b"sentinel")
            with self.assertRaises(ValueError):
                cardio.write_checked(image, area, off, data, board)
            self.assertEqual(image.getvalue(), b"sentinel")
