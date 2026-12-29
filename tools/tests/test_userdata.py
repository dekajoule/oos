# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""Android's data partition at /data (docs/boot.md, "Android's data partition"): oos-mount-userdata on a small card
file with fake losetup, e2fsck and mount, and oos-data-close with the partition mounted. No card, no scope."""
import os
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

BIN = Path(__file__).resolve().parents[2] / "rootfs/initramfs/bin"
PARM, USERDATA = 8, 40  # sectors of the card file
FAKES = {
    "oos-conf": 'echo "$KEY"',
    "losetup": 'echo "losetup $*" >> "$DIR/trace"\n[ "$1" != -f ] || echo /dev/loop1',
    "e2fsck": 'echo "e2fsck $*" >> "$DIR/trace"\nexit "$FSCK"',
    "mount": 'echo "mount $*" >> "$DIR/trace"\nexit "${MOUNT:-0}"',
    "umount": 'echo "umount $*" >> "$DIR/trace"',
    "timeout": 'shift\nexec "$@"',
    "sync": "exit 0",
}


class Userdata(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.d = d = Path(directory.name)
        for sub in ("bin", "tmp", "proc"):
            (d / sub).mkdir()
        for name, body in FAKES.items():
            (d / "bin" / name).write_text("#!/bin/sh\n" + body + "\n")
            (d / "bin" / name).chmod(0o755)
        (d / "proc/mounts").write_text("")
        (d / "board").write_text(f"OOS_PARM_LBA={PARM}\nOOS_USERDATA_LBA={USERDATA}\n")
        self.env = dict(os.environ, PATH=f"{d}/bin:{os.environ['PATH']}", DIR=str(d), KEY="on", FSCK="0",
                        OOS_BOARD_FILE=str(d / "board"), OOS_TMP=str(d / "tmp"), OOS_PROC=str(d / "proc"),
                        OOS_DATA=str(d / "oos"), OOS_USB=str(d / "usb"),
                        OOS_USERDATA=str(d / "stock"), OOS_USERDATA_DIR=str(d / "data"))
        self.card()

    def card(self, at=USERDATA - PARM, magic=b"\x53\xef", last=b"/data"):
        image = bytearray(64 * 512)
        table = b"PARM CMDLINE: -@0x%08X(userdata)" % at
        image[PARM * 512:PARM * 512 + len(table)] = table
        sb = (USERDATA + 2) * 512
        image[sb + 56:sb + 58] = magic
        image[sb + 136:sb + 136 + len(last)] = last
        (self.d / "card").write_bytes(image)

    def run_script(self, *command, **env):
        (self.d / "trace").write_text("")
        r = subprocess.run(["sh", str(BIN / command[0]), *command[1:]], env=dict(self.env, **env), capture_output=True,
                           text=True, timeout=30)
        return r, (self.d / "trace").read_text().splitlines()

    def mount(self, **env):
        return self.run_script("oos-mount-userdata", str(self.d / "card"), **env)

    # Break it catches: another offset, a mount before the check, or the whole of Android's files at /data
    def test_the_folder_oos_is_mounted_after_the_check(self):
        for status in ("0", "1"):
            with self.subTest(status=status):
                r, trace = self.mount(FSCK=status)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                self.assertEqual(trace, ["losetup -f", f"losetup -o {USERDATA * 512} /dev/loop1 {self.d}/card",
                                         "e2fsck -p /dev/loop1",
                                         f"mount -t ext4 -o noatime,nodev,nosuid /dev/loop1 {self.d}/stock",
                                         f"mount -o bind {self.d}/stock/oos {self.d}/data"])
                self.assertEqual((self.d / "stock/oos").stat().st_mode & 0o777, 0o700)

    # Break it catches: a scope whose owner did not ask for it, or a card that is not laid out as assumed, being written
    def test_nothing_is_touched_without_the_key_or_on_another_layout(self):
        cases = {"key off": ({}, {"KEY": "off"}, 0), "key missing": ({}, {"KEY": ""}, 0),
                 "elsewhere in the table": ({"at": 7}, {}, 1), "no ext4": ({"magic": b"\0\0"}, {}, 1),
                 "another filesystem": ({"last": b"/cache"}, {}, 1)}
        for name, (card, env, status) in cases.items():
            with self.subTest(name):
                self.card(**card)
                r, trace = self.mount(**env)
                self.assertEqual((r.returncode, trace), (status, []), r.stdout)

    # Break it catches: a damaged filesystem mounted writable, a mount after the close began, or a loop device left
    def test_a_failure_leaves_nothing_mounted_and_frees_the_loop_device(self):
        r, trace = self.mount(FSCK="4")
        self.assertEqual((r.returncode, trace[-1]), (1, "losetup -d /dev/loop1"))
        self.assertFalse(any(t.startswith("mount") for t in trace))
        r, trace = self.mount(MOUNT="1")
        self.assertEqual((r.returncode, trace[-1]), (1, "losetup -d /dev/loop1"))
        (self.d / "tmp/oos-closing").write_text("")
        r, trace = self.mount()
        self.assertEqual((r.returncode, trace), (1, []))

    def test_a_link_cannot_redirect_the_bind_mount(self):
        (self.d / "stock").mkdir()
        (self.d / "stock/oos").symlink_to(self.d / "tmp")
        r, trace = self.mount()
        self.assertEqual(r.returncode, 1)
        self.assertFalse(any("bind" in t for t in trace))
        self.assertEqual(trace[-2:], [f"umount {self.d}/stock", "losetup -d /dev/loop1"])

    def test_a_close_during_the_mount_undoes_it(self):
        (self.d / "bin/mount").write_text('#!/bin/sh\ntouch "$OOS_TMP/oos-closing"\n')
        r, trace = self.mount()
        self.assertEqual(r.returncode, 1)
        self.assertEqual(trace[-2:], [f"umount {self.d}/stock", "losetup -d /dev/loop1"])

    def seen(self, line, count=1):
        """`line` in the trace, also from a process the script did not wait for."""
        until = time.monotonic() + 30
        while (self.d / "trace").read_text().splitlines().count(line) < count:
            self.assertLess(time.monotonic(), until, f"no {line!r}")
            time.sleep(0.01)

    # Break it catches: the power cut with the partition writable, or a busy or hanging one that holds the close up
    def test_the_close_and_the_reopen_include_it(self):
        (self.d / "proc/mounts").write_text(f"/dev/mmcblk0p1 {self.d}/oos ext4 rw 0 0\n"
                                            f"/dev/loop1 {self.d}/stock ext4 rw 0 0\n")
        r, _ = self.run_script("oos-data-close", "close")
        self.assertEqual(r.returncode, 0)
        self.assertIn(f"{self.d}/oos read only", r.stdout)
        self.seen(f"mount -o remount,ro {self.d}/stock")
        r, trace = self.run_script("oos-data-close", "reopen")
        self.assertEqual((r.returncode, trace[-1]), (0, f"mount -o remount,rw {self.d}/stock"))
        # Hold the read-only remount until reopen has already made the partition writable.
        (self.d / "bin/mount").write_text('''#!/bin/sh
case "$2:$3" in
remount,ro:*/stock)
    until [ -e "$DIR/closed" ]; do sleep 0.05; done
    echo late >> "$DIR/trace" ;;
remount,rw:*/stock) echo writable >> "$DIR/trace" ;;
esac
''')
        r, trace = self.run_script("oos-data-close", "close")
        self.assertEqual((r.returncode, trace), (0, []))
        r, trace = self.run_script("oos-data-close", "reopen")
        self.assertEqual((r.returncode, trace), (0, ["writable"]))
        (self.d / "closed").write_text("")
        self.seen("late")
        self.seen("writable", 2)


if __name__ == "__main__":
    unittest.main()
