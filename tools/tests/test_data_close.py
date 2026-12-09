# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""Closing the card (docs/boot.md, "Closing the card"): oos-data-close and oos-usb's answer, with fake mount, umount,
sync and sleep, a mount table of their own and a fake USB disk. No card, no stick, no scope."""
import os
import select
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "rootfs/initramfs/bin"
SLEEP = shutil.which("sleep")

# The mount table is $OOS_PROC/mounts; each fake edits it as the real one would change. UMOUNT_STATUS=1 makes the
# stick busy (a lazy unmount still detaches it), REMOUNT_STATUS=1 the card. UMOUNT_HANGS=1 makes the stick's unmount
# hang until the test releases it ($DIR/release); a lazy one still detaches it. Left alone it ends after 120 s at the
# earliest, later than the test gives up on oos-usb, so oos-usb cannot pass by waiting for it.
FAKES = {
    "timeout": 'shift\nexec "$@"',
    "sync": "exit 0",
    "umount": r"""lazy=
[ "$1" = -l ] && { lazy=1; shift; }
echo "umount $lazy $1" >> "$DIR/trace"
if [ -z "$lazy" ] && [ -n "${UMOUNT_HANGS:-}" ]; then
	n=0
	while [ ! -e "$DIR/release" ] && [ $n -lt 2400 ]; do "$REAL_SLEEP" 0.05; n=$((n + 1)); done
	exit 1
fi
[ -z "$lazy" ] && [ "${UMOUNT_STATUS:-0}" != 0 ] && exit 1
grep -v " $1 " "$OOS_PROC/mounts" > "$DIR/m" ; cat "$DIR/m" > "$OOS_PROC/mounts"
exit 0""",
    "mount": r"""echo "mount $*" >> "$DIR/trace"
case "$2" in
remount,ro|remount,rw)
	[ "${REMOUNT_STATUS:-0}" != 0 ] && exit 1
	sed "s| $3 ext4 r[ow],| $3 ext4 ${2#remount,},|" "$OOS_PROC/mounts" > "$DIR/m"; cat "$DIR/m" > "$OOS_PROC/mounts" ;;
*) echo "$5 $6 $2 rw 0 0" >> "$OOS_PROC/mounts" ;;
esac""",
    # oos-usb's rounds: the second one asks for the close, the third (ROUNDS) ends the loop. Its waits for an unmount
    # (0.1 s) are real ones, counted in $DIR/waits and bounded by OOS_USB_WAIT
    "sleep": r"""[ "$1" = 0.1 ] && { echo >> "$DIR/waits"; exec "$REAL_SLEEP" "$1"; }
n=$(( $(cat "$DIR/rounds" 2>/dev/null || echo 0) + 1 )); echo $n > "$DIR/rounds"
[ $n = 2 ] && : > "$OOS_TMP/oos-closing"
[ $n -ge "${ROUNDS:-3}" ] && kill $PPID
exit 0""",
}


class Fixture(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.d = d = Path(directory.name)
        for sub in ("bin", "tmp", "oos", "usb", "proc", "sys/block/sda/sda1", "sys/class/block/sda1"):
            (d / sub).mkdir(parents=True)
        for name, body in FAKES.items():
            path = d / "bin" / name
            path.write_text("#!/bin/sh\n" + body + "\n")
            path.chmod(0o755)
        # a generous bound for an unmount that ends: the fakes are slow only on a loaded host
        self.env = dict(os.environ, PATH=f"{d}/bin:{os.environ['PATH']}", DIR=str(d), OOS_TMP=str(d / "tmp"),
                        OOS_DATA=str(d / "oos"), OOS_USB=str(d / "usb"), OOS_PROC=str(d / "proc"),
                        OOS_SYS=str(d / "sys"), REAL_SLEEP=SLEEP, OOS_USB_WAIT="300")

    def mounts(self, stick):
        text = f"/dev/mmcblk0p5 {self.d}/oos ext4 rw,noatime 0 0\n"
        if stick:
            text += f"/dev/sda1 {self.d}/usb vfat rw 0 0\n"
        (self.d / "proc/mounts").write_text(text)

    def run_close(self, what, **env):
        return subprocess.run(["sh", str(BIN / "oos-data-close"), what], env=dict(self.env, **env),
                              capture_output=True, text=True, timeout=30)

    def report(self):
        f = self.d / "oos/oos-close.report"
        return f.read_text() if f.exists() else None


class Close(Fixture):
    # Break it catches: a stick mounted by oos-usb after the close began, or a reopen that leaves oos-usb refusing
    def test_a_clean_close_refuses_new_mounts_and_its_reopen_admits_them_again(self):
        self.mounts(True)
        r = self.run_close("close")
        self.assertEqual((r.returncode, r.stdout.strip()),
                         (0, f"oos-data-close: stick unmounted, {self.d}/oos read only"))
        self.assertTrue((self.d / "tmp/oos-closing").exists(), "oos-usb mounts nothing new")
        self.assertIsNone(self.report())
        (self.d / "tmp/oos-usb.closed").write_text("idle\n")
        r = self.run_close("reopen")
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertIn(" ext4 rw,", (self.d / "proc/mounts").read_text())
        self.assertFalse((self.d / "tmp/oos-closing").exists())
        self.assertFalse((self.d / "tmp/oos-usb.closed").exists())

    # Break it catches: a failed unmount that the next start never hears about, or /oos made writable after it
    def test_a_stick_that_does_not_unmount_is_detached_reported_and_no_reopen_follows(self):
        self.mounts(True)
        r = self.run_close("close", UMOUNT_STATUS="1")
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertIn("stick detached", r.stdout)
        self.assertEqual(self.report(), "stick: not unmounted, detached\n")
        self.assertIn(" ext4 ro,", (self.d / "proc/mounts").read_text(), "the close goes on")
        r = self.run_close("reopen")
        self.assertEqual((r.returncode, r.stdout.strip()),
                         (1, f"oos-data-close: {self.d}/oos not made writable: the close was not clean"))
        self.assertIn(" ext4 ro,", (self.d / "proc/mounts").read_text(), "/oos stays as it is")

    # Break it catches: a drain of oos-ui that gave up, followed by a reopen when the power did not go
    def test_a_drain_that_gave_up_keeps_the_card_read_only(self):
        self.mounts(False)
        (self.d / "tmp/oos-data.unclean").write_text("")
        self.assertEqual(self.run_close("close").returncode, 0)
        self.assertEqual(self.run_close("reopen").returncode, 1)
        self.assertNotIn("remount,rw", (self.d / "trace").read_text())

    # Break it catches: a stick oos-usb could only detach, reported neither to the next start nor to the reopen
    def test_a_stick_oos_usb_detached_is_reported_and_no_reopen_follows(self):
        self.mounts(False)
        (self.d / "tmp/oos-usb.closed").write_text("detached\n")
        r = self.run_close("close")
        self.assertEqual((r.returncode, r.stdout.strip()),
                         (0, f"oos-data-close: stick detached, {self.d}/oos read only"))
        self.assertEqual(self.report(), "stick: not unmounted, detached\n")
        self.assertTrue((self.d / "tmp/oos-data.unclean").exists())
        self.assertEqual(self.run_close("reopen").returncode, 1)

    # Break it catches: a stick that oos-usb unmounted between the look and the umount counted as detached
    def test_a_stick_unmounted_by_oos_usb_meanwhile_is_not_a_failure(self):
        self.mounts(True)
        (self.d / "bin/umount").write_text('#!/bin/sh\ngrep -v " $1 " "$OOS_PROC/mounts" > "$DIR/m"\n'
                                           'cat "$DIR/m" > "$OOS_PROC/mounts"\nexit 1\n')
        r = self.run_close("close")
        self.assertIn("stick unmounted", r.stdout)
        self.assertIsNone(self.report())
        self.assertFalse((self.d / "tmp/oos-data.unclean").exists())


class UsbAnswer(Fixture):
    def usb(self, **env):
        """Runs oos-usb and returns once every process it started has ended: they all inherit the write end of a pipe,
        so its end of file comes after their last change to the mount table and the trace."""
        ended, held = os.pipe()
        try:
            try:
                r = subprocess.run(["sh", str(BIN / "oos-usb")], env=dict(self.env, **env), capture_output=True,
                                   text=True, timeout=60, pass_fds=(held,))
            finally:
                # oos-usb has returned (or was given up): only now does a hanging unmount end
                os.close(held)
                (self.d / "release").write_text("")
                self.assertTrue(select.select([ended], [], [], 60)[0], "a process started by oos-usb does not end")
        finally:
            os.close(ended)
        trace = (self.d / "trace").read_text().splitlines() if (self.d / "trace").exists() else []
        answer = self.d / "tmp/oos-usb.closed"
        return r.stdout, trace, answer.read_text().strip() if answer.exists() else None

    # Break it catches: oos-ui's drain waiting for an answer that never comes, or a stick mounted after the close began
    def test_oos_usb_unmounts_its_stick_and_answers_once_the_close_begins(self):
        self.mounts(False)
        out, trace, answer = self.usb(OOS_USB_ROUND="0")
        self.assertIn("oos-usb: sda1 on", out)
        self.assertIn("oos-usb: closing: sda1 unmounted", out)
        self.assertEqual(answer, "unmounted")
        self.assertEqual(sum(t.startswith("mount ") for t in trace), 1, "nothing mounted after the close began")

    def test_a_busy_stick_is_answered_as_busy(self):
        self.mounts(False)
        _, _, answer = self.usb(UMOUNT_STATUS="1")
        self.assertEqual(answer, "busy")

    # Break it catches: an unmount that hangs keeping oos-usb from ever answering (oos-ui's drain then gives up with
    # the stick mounted), or a later round turning the answer into `idle`
    def test_an_unmount_that_hangs_is_given_up_within_the_bound_and_answered_as_detached(self):
        self.mounts(False)
        out, trace, answer = self.usb(UMOUNT_HANGS="1", OOS_USB_WAIT="2", ROUNDS="4")
        self.assertIn("oos-usb: closing: sda1 not unmounted within 0.2 s, detached", out)
        self.assertEqual(len((self.d / "waits").read_text().splitlines()), 2, "given up after OOS_USB_WAIT waits")
        self.assertEqual(answer, "detached")
        self.assertIn(f"umount 1 {self.d}/usb", trace)
        self.assertNotIn(f" {self.d}/usb ", (self.d / "proc/mounts").read_text(), "the stick is detached")


if __name__ == "__main__":
    unittest.main()
