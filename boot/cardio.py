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
