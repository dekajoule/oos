# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""oos-crash-save with a fake pstore, a small fake /oos with a fake `df` on PATH, and the real exit ledger: the key,
the mount, the limits, and a cut before and after every command it runs. No card, no scope, no real waits."""
import concurrent.futures
import hashlib
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "rootfs/initramfs/bin"
PANIC = b"Panic#1 Part1\n<0>[ 41.250000] Kernel panic - not syncing: sysrq triggered crash\n" + b"<4>[ 41.2] x\n" * 300
# the console of the crashed start, larger than the 64 KiB that are kept
CONSOLE = b"".join(b"[%9.6f] console line %d\n" % (i / 100, i) for i in range(4000))
# the console of a start after it, which pstore holds when a record kept there is archived on a later start
LATER = b"[    1.000000] a later start, not the crash\n" * 10
# commands that count their calls; the CUT_AT-th call cuts the power (SIGKILL to the whole group) before or after it.
# No two of them run at once in a pipeline (cmp reads what tail writes), so the count is the same in every run.
CUT = ("cp", "tail", "sync", "mv", "rm", "mkdir", "md5sum", "du")
WRAP = r"""#!/bin/sh
n=$(($(cat "$DIR/calls" 2>/dev/null || echo 0) + 1)); echo $n > "$DIR/calls"
if [ "$n" = "${CUT_AT:-0}" ] && [ "$CUT_MODE" = before ]; then : > "$DIR/cut"; kill -KILL 0; fi
"$REAL" "$@"; rc=$?
if [ "$n" = "${CUT_AT:-0}" ]; then : > "$DIR/cut"; kill -KILL 0; fi
exit $rc
"""
DF = r"""#!/bin/sh
echo "Filesystem 1024-blocks Used Available Capacity Mounted on"
echo "/dev/mmcblk0p1 16384 $((16384 - ${FREE_KB:-12000})) ${FREE_KB:-12000} 25% $OOS_DATA"
"""


class Save(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.fresh(Path(directory.name))

    def fresh(self, d):
        self.d = d
        for sub in ("bin", "tmp", "oos", "proc", "pstore"):
            (d / sub).mkdir(exist_ok=True)
        self.mounts("rw")
        (d / "proc/uptime").write_text("23.40 20.00\n")
        (d / "boot_id").write_text("5e5e5e5e-0000-4000-8000-00000000000b\n")
        (d / "build").write_text("v0.3.0-test\n")
        (d / "oos/system.conf").write_text("ui.lang = en\nboot.watchdog = on\n")
        (d / "oos/panic-restarts").unlink(missing_ok=True)
        self.record(PANIC)
        (d / "pstore/console-ramoops-0").write_bytes(CONSOLE)
        (d / "pstore/pmsg-ramoops-0").write_bytes(b"user space message\n")
        # timeout runs its command in the same process group, so that a cut under it ends the whole save
        fakes = {"df": DF, "sync.real": 'echo "$*" >> "$DIR/synced"', "timeout": 'shift\nexec "$@"'}
        if not shutil.which("flock"):
            fakes["flock"] = "exit 0"
        for name, body in fakes.items():
            self.tool(name, body)
        for name in CUT:
            real = d / "bin/sync.real" if name == "sync" else shutil.which(name)
            self.tool(name, WRAP.replace('"$REAL"', f'"{real}"'))
        self.tool("exits", WRAP.replace('"$REAL"', f'sh "{BIN / "oos-ui-exits"}"').replace(
            'echo $n > "$DIR/calls"', 'echo $n > "$DIR/calls"\n[ -z "$EXITS_FAIL" ] || exit 1'))
        self.env = dict(os.environ, PATH=f"{d}/bin:{os.environ['PATH']}", DIR=str(d), OOS_TMP=str(d / "tmp"),
                        OOS_DATA=str(d / "oos"), OOS_PROC=str(d / "proc"), OOS_PSTORE=str(d / "pstore"),
                        OOS_CONF=str(BIN / "oos-conf"), OOS_CONF_FILES=str(d / "oos/system.conf"),
                        OOS_UI_EXITS=str(d / "bin/exits"), OOS_BOOT_ID=str(d / "boot_id"),
                        OOS_UPTIME=str(d / "proc/uptime"), OOS_BUILD=str(d / "build"), CUT_MODE="before")

    def tool(self, name, body):
        path = self.d / "bin" / name
        path.write_text(body if body.startswith("#!") else "#!/bin/sh\n" + body + "\n")
        path.chmod(0o755)

    def mounts(self, mode):
        line = f"/dev/mmcblk0p1 {self.d}/oos ext4 {mode},noatime 0 0\n" if mode else ""
        (self.d / "proc/mounts").write_text("proc /proc proc rw 0 0\n" + line)

    def record(self, data, name="dmesg-ramoops-0", seen=True):
        (self.d / "pstore" / name).write_bytes(data)
        # the panic counter of the watchdog step ran before (rcS) and has seen it
        if seen:
            with open(self.d / "oos/panic-restarts", "a") as f:
                f.write(f"seen {hashlib.md5(data).hexdigest()}\n")

    def run_save(self, **env):
        (self.d / "calls").unlink(missing_ok=True)
        r = subprocess.run(["sh", str(BIN / "oos-crash-save")], env=dict(self.env, **env), capture_output=True,
                           text=True, timeout=60, start_new_session=True)
        return r

    def save(self, **env):
        r = self.run_save(**env)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        return r.stdout

    def archives(self):
        crash = self.d / "oos/crash"
        return sorted((p.name for p in crash.iterdir() if p.name[0].isdigit()), key=lambda n: int(n.split("-")[0])) \
            if crash.exists() else []

    def ledger(self):
        f = self.d / "oos/oos-ui.exits"
        return [line.split() for line in f.read_text().splitlines()] if f.exists() else []

    def pstore(self):
        return sorted(p.name for p in (self.d / "pstore").iterdir())

    def screen(self):
        f = self.d / "tmp/oos-boot.status"
        return [line.split("\t") for line in f.read_text().splitlines()] if f.exists() else []

    def later_start(self):
        """A restart: pstore's console is now that of the start that ran oos-crash-save before."""
        (self.d / "pstore/console-ramoops-0").write_bytes(LATER)
        (self.d / "boot_id").write_text("5e5e5e5e-0000-4000-8000-00000000000c\n")

    def assert_saved_once(self, data=PANIC, n=1):
        names = self.archives()
        self.assertEqual(len(names), 1, names)
        a = self.d / "oos/crash" / names[0]
        key = hashlib.md5(data).hexdigest()[:12]
        self.assertTrue(names[0].startswith(f"{n}-") and names[0].endswith("-" + key), names[0])
        self.assertEqual((a / "dmesg-ramoops-0").read_bytes(), data)
        self.assertEqual((a / "console-ramoops-0").read_bytes(), CONSOLE[-65536:])
        self.assertTrue((a / "counted").exists())
        self.assertEqual(sorted(p.name for p in a.iterdir()),
                         ["console-ramoops-0", "counted", "dmesg-ramoops-0", "info"])
        self.assertEqual([e[0] for e in self.ledger()], ["panic"])
        self.assertEqual(self.ledger()[0][3], key)
        self.assertEqual(self.pstore(), ["pmsg-ramoops-0"])
        self.assertFalse((self.d / "oos/crash/.new").exists())
        return a

    def assert_untouched(self):
        self.assertFalse((self.d / "oos/crash").exists())
        self.assertEqual(self.ledger(), [])
        self.assertEqual(self.pstore(), ["console-ramoops-0", "dmesg-ramoops-0", "pmsg-ramoops-0"])

    def test_a_panic_is_archived_counted_and_cleared(self):
        out = self.save()
        a = self.assert_saved_once()
        info = (a / "info").read_text().splitlines()
        self.assertEqual(info, ["reason panic", "saved-by-boot 5e5e5e5e-0000-4000-8000-00000000000b",
                                "saved-at-uptime 23.40", "saved-by-build v0.3.0-test"])
        self.assertIn(f"archived in {self.d}/oos/crash/{a.name}", out)
        self.assertIn("counted in the exit ledger (1 abnormal exits", out)
        self.assertEqual([s[1:3] for s in self.screen()], [["warn", "Crash record"]])
        self.assertIn(a.name, self.screen()[0][3])
        # the next start finds nothing more to do
        self.assertIn("no panic or oops record", self.save())
        self.assert_saved_once()

    def test_an_oops_and_a_later_panic_give_two_archives_and_two_counts(self):
        oops = b"Oops#1 Part1\n<1>[ 9.1] Unable to handle kernel NULL pointer dereference\n"
        self.record(oops)
        self.save()
        self.assertIn("reason oops", (self.d / "oos/crash" / self.archives()[0] / "info").read_text())
        self.record(PANIC)
        self.save()
        self.assertEqual([n.split("-")[0] for n in self.archives()], ["1", "2"])
        self.assertEqual([e[0] for e in self.ledger()], ["panic", "panic"])

    def test_the_key_off_leaves_everything_alone(self):
        for conf in ("boot.watchdog = off\n", "ui.lang = en\n", None):
            with self.subTest(conf=conf):
                f = self.d / "oos/system.conf"
                f.unlink(missing_ok=True)
                if conf:
                    f.write_text(conf)
                self.assertIn("boot.watchdog is off: pstore left alone", self.save())
                self.assert_untouched()
                self.assertFalse((self.d / "calls").exists(), "a command ran with the key off")
                self.assertEqual(self.screen(), [])

    def test_without_a_writable_data_partition_nothing_is_archived(self):
        for mode in ("ro", None):
            with self.subTest(mode=mode):
                self.mounts(mode)
                out = self.save()
                self.assertIn("not archived: " + str(self.d / "oos") + " is not mounted writable", out)
                self.assert_untouched()
                self.assertIn("panic of the last start not archived", self.screen()[-1][3])

    def test_records_without_a_panic_or_an_oops_stay_in_pstore(self):
        self.record(b"Reboot#1 Part1\n<6>[ 3.0] reboot: Restarting system\n")
        self.assertIn("no panic or oops record", self.save())
        self.assert_untouched()
        (self.d / "pstore/dmesg-ramoops-0").unlink()
        self.save()
        self.assertEqual(self.pstore(), ["console-ramoops-0", "pmsg-ramoops-0"])

    def test_the_free_space_and_the_budget_are_kept(self):
        # 4 MiB stay free: the archive needs about 80 KiB
        out = self.save(FREE_KB="4150")
        self.assertIn("4150 KiB free", out)
        self.assert_untouched()
        self.save(FREE_KB="4200")
        self.assert_saved_once()
        # a record larger than the 1 MiB of /oos/crash is not archived
        self.record(b"Panic#1 Part1\n" + b"x" * (1100 * 1024))
        out = self.save()
        self.assertIn("over the budget of 1024 KiB", out)
        self.assertEqual(len(self.archives()), 1)
        self.assertIn("dmesg-ramoops-0", self.pstore())

    def test_the_oldest_archives_go_beyond_1_mib_never_the_new_one(self):
        crash = self.d / "oos/crash"
        for n in (1, 2, 3):
            (crash / f"{n}-19700101T000000Z-00000000000{n}").mkdir(parents=True)
            (crash / f"{n}-19700101T000000Z-00000000000{n}/dmesg-ramoops-0").write_bytes(b"y" * 400 * 1024)
        out = self.save()
        names = self.archives()
        self.assertEqual([n.split("-")[0] for n in names], ["2", "3", "4"])
        self.assertIn("removed", out)
        # a large new archive: every older one goes, the new one stays
        self.record(b"Panic#1 Part1\n" + b"z" * (960 * 1024))
        self.save()
        self.assertEqual([n.split("-")[0] for n in self.archives()], ["5"])

    # Break it catches: a retry that takes the archive for damaged because pstore's console changed with the restart,
    # and makes it again with that later console (the crash's is lost)
    def test_a_panic_the_counter_has_not_seen_stays_in_pstore_until_it_has(self):
        (self.d / "oos/panic-restarts").write_text("seen 0123\nchain 41 b00t\n")
        out = self.save()
        self.assertIn("pstore kept: oos-panic-count has not seen the record yet", out)
        self.assertEqual(len(self.archives()), 1)
        self.assertEqual([e[0] for e in self.ledger()], ["panic"])
        self.assertIn("dmesg-ramoops-0", self.pstore())
        # the next start: the counter has seen it now; cleared, and not counted again; the console is still the crash's
        self.later_start()
        with open(self.d / "oos/panic-restarts", "a") as f:
            f.write(f"seen {hashlib.md5(PANIC).hexdigest()}\n")
        out = self.save()
        self.assertNotIn("does not match", out)
        self.assert_saved_once()

    def test_a_ledger_that_fails_keeps_the_record_and_the_next_start_counts_once(self):
        out = self.save(EXITS_FAIL="1")
        self.assertIn("the exit ledger did not take the count", out)
        self.assertEqual(len(self.archives()), 1)
        self.assertIn("dmesg-ramoops-0", self.pstore())
        self.later_start()
        out = self.save()
        self.assertNotIn("does not match", out)
        self.assert_saved_once()

    def test_a_pstore_that_is_not_cleared_is_cleared_by_the_next_start(self):
        # a clear that failed: the archive is in place and counted, pstore still holds the record
        self.save()
        self.record(PANIC)
        self.later_start()
        out = self.save()
        self.assertNotIn("does not match", out)
        self.assert_saved_once()

    # Break it catches: a repair that removes the damaged archive before the new one is in place (a budget, free space
    # or a cut would leave none), one that takes pstore's later console, or one that counts again
    def test_a_damaged_archive_is_made_again_beside_it_with_its_console_and_not_counted_twice(self):
        self.save()
        a = self.assert_saved_once()
        # pstore was not cleared (as after a cut), the start after it restarted, and the archive's copy is damaged
        self.record(PANIC)
        self.later_start()
        (a / "dmesg-ramoops-0").write_bytes(b"Panic#1 Part1\ndamaged\n")
        # no room for the new copy: the damaged one stays, so does the record
        out = self.save(FREE_KB="4100")
        self.assertIn("does not match the record", out)
        self.assertEqual(self.archives(), [a.name])
        self.assertEqual((a / "console-ramoops-0").read_bytes(), CONSOLE[-65536:])
        self.assertIn("dmesg-ramoops-0", self.pstore())
        self.assertIn("does not match the record", self.save())
        self.assert_saved_once(n=2)

    def test_a_cut_during_a_repair_keeps_the_console_and_one_count(self):
        def damaged(c):
            c.save()
            c.record(PANIC)
            c.later_start()
            (c.d / "oos/crash" / c.archives()[0] / "dmesg-ramoops-0").write_bytes(b"Panic#1 Part1\ndamaged\n")

        damaged(self)
        self.save()
        total = int((self.d / "calls").read_text())

        def case(mode, at):
            c = Save("test_a_panic_is_archived_counted_and_cleared")
            with tempfile.TemporaryDirectory() as t:
                c.fresh(Path(t))
                damaged(c)
                r = c.run_save(CUT_AT=str(at), CUT_MODE=mode)
                c.assertTrue((c.d / "cut").exists(), r.stdout + r.stderr)
                # an archive of the crash, with its console, at every point
                c.assertTrue(any((c.d / "oos/crash" / n / "console-ramoops-0").read_bytes() == CONSOLE[-65536:]
                                 for n in c.archives()), c.archives())
                c.save()
                c.assert_saved_once(n=2)

        cuts = [("before", at) for at in range(1, total + 1)] + [("after", total)]
        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
            runs = {cut: pool.submit(case, *cut) for cut in cuts}
        for cut, run in runs.items():
            with self.subTest(cut=cut):
                run.result()

    def test_a_cut_at_any_step_gives_one_archive_and_one_count(self):
        self.save()
        total = int((self.d / "calls").read_text())
        self.assertGreater(total, 10)

        def case(mode, at):
            # one start cut at that point, then the next start, each in its own directory (they run side by side)
            c = Save("test_a_panic_is_archived_counted_and_cleared")
            with tempfile.TemporaryDirectory() as t:
                c.fresh(Path(t))
                r = c.run_save(CUT_AT=str(at), CUT_MODE=mode)
                c.assertTrue((c.d / "cut").exists(), r.stdout + r.stderr)
                # never pstore cleared before the archive is in place and counted
                if "dmesg-ramoops-0" not in c.pstore():
                    c.assertEqual(len(c.archives()), 1)
                    c.assertTrue((c.d / "oos/crash" / c.archives()[0] / "counted").exists())
                    c.assertEqual(len(c.ledger()), 1)
                c.assertLessEqual(len(c.ledger()), 1)
                c.save()
                c.assert_saved_once()

        # a cut after a command is a cut before the next one, with the shell's own writes between them done: before
        # every command, and after the last
        cuts = [("before", at) for at in range(1, total + 1)] + [("after", total)]
        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
            runs = {cut: pool.submit(case, *cut) for cut in cuts}
        for cut, run in runs.items():
            with self.subTest(cut=cut):
                run.result()

if __name__ == "__main__":
    unittest.main()
