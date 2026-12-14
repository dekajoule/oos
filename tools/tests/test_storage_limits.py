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
    selectors = [("boot", "OOS_BOOT_LBA", b"OOSK"), ("fallback-selector", "OOS_BACKUP_LBA", b"BAKK")]

    def setUp(self):
        self.board = boardconf.load()
        self.file = tempfile.TemporaryFile(buffering=0)
        self.addCleanup(self.file.close)
        self.card = SectorFile(self.file)
        self.file.truncate((int(self.board["OOS_BACKUP_LBA"]) + 1) * 512)
        self.file.seek(int(self.board["OOS_PARM_LBA"]) * 512)
        self.file.write(("PARM " + self.board["OOS_PARM_MARKS"]).encode().ljust(1024, b"\0"))

    def test_selector_updates_preserve_the_rest_of_each_sector(self):
        for area, key, initial in self.selectors:
            with self.subTest(area=area):
                offset = int(self.board[key]) * 512
                self.file.seek(offset)
                self.file.write(initial + b"s" * 508)
                cardio.write_checked(self.card, area, offset, b"KRNL", self.board)
                self.file.seek(offset)
                self.assertEqual(self.file.read(512), b"KRNL" + b"s" * 508)

    def test_incomplete_or_shifted_selectors_leave_the_sector_untouched(self):
        for area, key, initial in self.selectors:
            offset = int(self.board[key]) * 512
            original = initial + b"s" * 508
            for shift, length in [(0, n) for n in range(4)] + [(1, 3), (2, 2), (3, 1), (-1, 4), (1, 4)]:
                with self.subTest(area=area, shift=shift, length=length):
                    self.file.seek(offset)
                    self.file.write(original)
                    with self.assertRaises(ValueError):
                        cardio.write_checked(self.card, area, offset + shift, b"x" * length, self.board)
                    self.file.seek(offset)
                    self.assertEqual(self.file.read(512), original)

    def test_full_image_writes_preserve_neighbours(self):
        for area, key, size_key in [("recovery", "OOS_RECOVERY_LBA", "OOS_IMAGE_SECTORS"),
                                    ("fallback", "OOS_BACKUP_LBA", "OOS_BOOT_SECTORS")]:
            with self.subTest(area=area):
                offset = int(self.board[key]) * 512
                size = int(self.board[size_key]) * 512
                # A padded synthetic KRNL image with distinct header and tail sectors.
                image = (b"KRNL" + b"i" * (size - 516) + b"end").ljust(size, b"\0")
                before, after = b"b" * 512, b"a" * 512
                self.file.truncate(offset + size + 512)
                self.file.seek(offset - 512)
                self.file.write(before)
                self.file.seek(offset + size)
                self.file.write(after)
                cardio.write_checked(self.card, area, offset, image, self.board)
                self.file.seek(offset - 512)
                self.assertEqual(self.file.read(512), before)
                self.assertEqual(self.file.read(size), image)
                self.assertEqual(self.file.read(512), after)

    def test_image_writes_accept_partial_ranges(self):
        for area, key in [("recovery", "OOS_RECOVERY_LBA"), ("fallback", "OOS_BACKUP_LBA")]:
            with self.subTest(area=area):
                offset = int(self.board[key]) * 512
                self.file.seek(offset)
                self.file.write(b"s" * 512)
                cardio.write_checked(self.card, area, offset + 8, b"image", self.board)
                self.file.seek(offset)
                self.assertEqual(self.file.read(512), b"s" * 8 + b"image" + b"s" * 499)

    def test_image_writes_overlapping_a_selector_must_cover_it(self):
        offset = int(self.board["OOS_BACKUP_LBA"]) * 512
        original = b"BAKK" + b"s" * 508
        for start, length in [(0, 1), (0, 3), (1, 3), (2, 8), (3, 1)]:
            with self.subTest(start=start, length=length):
                self.file.seek(offset)
                self.file.write(original)
                with self.assertRaises(ValueError):
                    cardio.write_checked(self.card, "fallback", offset + start, b"x" * length, self.board)
                self.file.seek(offset)
                self.assertEqual(self.file.read(512), original)
        for start, length in [(0, 4), (0, 16), (4, 8), (8, 5)]:
            with self.subTest(valid=start, length=length):
                self.file.seek(offset)
                self.file.write(original)
                cardio.write_checked(self.card, "fallback", offset + start, b"x" * length, self.board)
                self.file.seek(offset)
                expected = bytearray(original)
                expected[start:start + length] = b"x" * length
                self.assertEqual(self.file.read(512), bytes(expected))

    def test_forbidden_ranges_leave_image_untouched(self):
        board = boardconf.load()
        for area, off, data in [("misc", 0, b"x"), ("boot", int(board["OOS_BOOT_LBA"]) * 512, b"KRNLx"),
                                ("recovery", 0, b"x"), ("fallback", 2**64, b"x")]:
            image = io.BytesIO(b"sentinel")
            with self.assertRaises(ValueError):
                cardio.write_checked(image, area, off, data, board)
            self.assertEqual(image.getvalue(), b"sentinel")
