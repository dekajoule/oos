# SPDX-License-Identifier: GPL-2.0-or-later
"""Open host card targets only after validating the opened object's identity."""
import os
from pathlib import Path
import plistlib
import re
import stat
import subprocess
import sys


def reader_allowed(removable, sd, size):
    """Whole removable media or an SD reader, between 1 and 128 GiB, never internal fixed disks."""
    return (removable or sd) and 1024**3 <= size <= 128 * 1024**3


def validate(f, path):
    meta = os.fstat(f.fileno())
    if stat.S_ISREG(meta.st_mode):
        return
    if sys.platform == "linux" and stat.S_ISBLK(meta.st_mode):
        node = Path(f"/sys/dev/block/{os.major(meta.st_rdev)}:{os.minor(meta.st_rdev)}")
        if (node / "partition").exists():
            raise ValueError("target must be a whole removable or SD card of 1 to 128 GiB")
        sd = (node / "device/type").exists() and (node / "device/type").read_text().strip() == "SD"
        removable = (node / "removable").read_text().strip() == "1"
        size = int((node / "size").read_text()) * 512
        if not reader_allowed(removable, sd, size):
            raise ValueError("target must be a whole removable or SD card of 1 to 128 GiB")
        return
    if sys.platform == "darwin" and (stat.S_ISCHR(meta.st_mode) or stat.S_ISBLK(meta.st_mode)):
        name = os.path.realpath(path)
        if not re.fullmatch(r"/dev/r?disk[0-9]+", name):
            raise ValueError("target must be a whole external card")
        info = plistlib.loads(subprocess.check_output(["diskutil", "info", "-plist", name]))
        sd = info.get("BusProtocol") in ("Secure Digital", "SD")
        if not info.get("WholeDisk") or not reader_allowed(not info.get("Internal", True), sd, info.get("TotalSize", 0)):
            raise ValueError("target must be a whole external or SD card of 1 to 128 GiB")
        if os.stat(name).st_rdev != meta.st_rdev:
            raise ValueError("target changed while checking its identity")
        return
    raise ValueError("target must be a regular image file or a whole removable card")


def open_card(path, mode):
    f = open(path, mode, buffering=0)
    try:
        validate(f, path)
    except BaseException:
        f.close()
        raise
    return f


def write_checked(f, area, offset, data, board):
    """Write a complete selector or a named image range after a fresh layout check."""
    import boardconf
    sector = 512
    boot, recovery, backup, image = (int(board[key]) * sector for key in
                                    ("OOS_BOOT_LBA", "OOS_RECOVERY_LBA", "OOS_BACKUP_LBA", "OOS_IMAGE_SECTORS"))
    ranges = {"boot": (boot, 4), "recovery": (recovery, image),
              "fallback": (backup, int(board["OOS_BOOT_SECTORS"]) * sector),
              "fallback-selector": (backup, 4)}
    if area not in ranges:
        raise ValueError("protected storage area")
    start, size = ranges[area]
    if area in ("boot", "fallback-selector"):
        if (offset, len(data)) != (start, size):
            raise ValueError("selector write must cover the complete field")
    elif not data or offset < start or offset + len(data) > start + size:
        raise ValueError("write outside named storage range")
    for field, width in ((boot, 4), (backup, 4)):
        if offset < field + width and offset + len(data) > field and not (
                offset <= field and offset + len(data) >= field + width):
            raise ValueError("write must cover an overlapped selector completely")
    f.seek(int(board["OOS_PARM_LBA"]) * sector)
    if boardconf.check_parm(f.read(1024), board):
        raise ValueError("unexpected card layout: nothing written")
    # Raw card devices require whole-sector transfers, including selector readback.
    begin = offset // sector * sector
    end = (offset + len(data) + sector - 1) // sector * sector
    f.seek(begin)
    original = f.read(end - begin)
    if len(original) != end - begin:
        raise OSError("short card sector read")
    payload = bytearray(original)
    payload[offset - begin:offset - begin + len(data)] = data
    f.seek(begin)
    view = memoryview(payload)
    while view:
        count = f.write(view)
        if not count:
            raise OSError("short card write")
        if count % sector:
            raise OSError("unaligned short card write")
        view = view[count:]
    os.fsync(f.fileno())
    if hasattr(os, "posix_fadvise"):
        page = 4096
        page_begin = begin // page * page
        length = (end + page - 1) // page * page - page_begin
        os.posix_fadvise(f.fileno(), page_begin, length, os.POSIX_FADV_DONTNEED)
    f.seek(begin)
    if f.read(end - begin) != payload:
        raise OSError("card readback mismatch")
