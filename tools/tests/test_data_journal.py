# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""oos-mount-data with e2fsprogs itself on a 16 MiB file in place of the data area: a first format has a journal; a cut
while a file is replaced is replayed by the start's check where ext2 is left unmounted; and the journal added to an
existing ext2 area with `data.journal = on` survives a cut at any write. dd stops the script in the middle of a write
as in test_data_first_format; mount and umount only note the call. Skipped, by name, without e2fsck, mke2fs, tune2fs
and debugfs. No card, no scope."""
import hashlib
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

import test_data_first_format as first

ROOT = Path(__file__).resolve().parents[2]
AREA = first.AREA
TOOLS = ("e2fsck", "mke2fs", "tune2fs", "debugfs")


def e2fsprogs():
    """The four tools, those beside e2fsck first (another mke2fs may come earlier on PATH), or None."""
    path = os.environ["PATH"] + ":/usr/sbin:/sbin:/opt/homebrew/opt/e2fsprogs/sbin"
    found = shutil.which("e2fsck", path=path)
    tools = {tool: shutil.which(tool, path=f"{Path(found).parent}:{path}") for tool in TOOLS} if found else {}
    return tools if tools and all(tools.values()) else None


E2FSPROGS = e2fsprogs()
FILES = {"oos-ui.setup": 3000, "setups/one.setup": 1500, "cal/ch1.cal": 9000, "shots/a.png": 70000}


def blob(name, size):
    return hashlib.shake_256(name.encode()).digest(size)


def journaled(image):
    return image[1024 + 92] & 4 != 0


@unittest.skipUnless(E2FSPROGS, "no e2fsprogs (e2fsck, mke2fs, tune2fs, debugfs): the journal of /oos is not tested")
class Journal(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = root = Path(directory.name)
        for sub in ("bin", "sys-block", "tmp", "files"):
            (root / sub).mkdir()
        fakes = {name: body for name, body in first.FAKES.items() if name in ("dd", "date", "wc", "mkdir", "df")}
        fakes["mount"] = "#!/bin/sh\necho mount >> trace"
        fakes["umount"] = "#!/bin/sh\necho umount >> trace"
        fakes["e2fsck"] = f'#!/bin/sh\necho "check $*" >> trace\nexec {E2FSPROGS["e2fsck"]} "$@"'
        fakes["mke2fs-e2fsprogs"] = f'#!/bin/sh\nexec {E2FSPROGS["mke2fs"]} "$@"'
        fakes["oos-conf"] = '#!/bin/sh\n[ "$1" = data.journal ] && echo "$DATA_JOURNAL"'
        fakes["tune2fs-e2fsprogs"] = f'#!/bin/sh\necho tune2fs >> trace\nexec {E2FSPROGS["tune2fs"]} "$@"'
        for name, body in fakes.items():
            (root / "bin" / name).write_text(body + "\n")
            (root / "bin" / name).chmod(0o700)
        for name, text in {"mounts": "", "uuid": first.UUID + "\n", "sys-block/start": "123456\n",
                           "sys-block/size": "32768\n",
                           "board": "OOS_OOSDATA_LBA=123456\nOOS_OOSDATA_SECTORS=32768\n"}.items():
            (root / name).write_text(text)
        source = (ROOT / "rootfs/initramfs/bin/oos-mount-data").read_text()
        for old, new in (("P=/dev/mmcblk0p1", "P=card"), ("S=/sys/class/block/mmcblk0p1", "S=sys-block"),
                         ("[ -b $P ]", "[ -f $P ]"), ("/proc/mounts", "mounts"),
                         ("RANDOM_UUID=/proc/sys/kernel/random/uuid", "RANDOM_UUID=uuid")):
            self.assertIn(old, source)
            source = source.replace(old, new)
        (root / "script").write_text(source)

    def tool(self, name, *args, image, check=True):
        env = dict(os.environ, MKE2FS_CONFIG="/nonexistent", E2FSPROGS_FAKE_TIME=first.NOW)
        return subprocess.run([E2FSPROGS[name], *args, str(image)], cwd=self.root, env=env, capture_output=True,
                              check=check)

    made = {}

    def ext2(self, path, *options, big=0):
        """A clean ext2 area with FILES, a deleted file's bytes left in its free blocks, and BIG bytes more."""
        key = (options, big)
        if key not in self.made:
            path.write_bytes(bytes(AREA))
            self.tool("mke2fs", "-q", "-F", "-t", "ext2", "-b", "1024", *options, "-L", "oosdata", image=path)
            commands = ["mkdir setups", "mkdir cal", "mkdir shots"]
            for name, size in dict(FILES, deleted=2_000_000, big=big).items():
                (self.root / "files" / name.replace("/", "_")).write_bytes(blob(name, size))
                commands.append(f"write files/{name.replace('/', '_')} {name}")
            commands.insert(-1, "rm deleted")
            (self.root / "commands").write_text("\n".join(commands if big else commands[:-1]) + "\n")
            self.tool("debugfs", "-w", "-f", "commands", image=path)
            self.assertEqual(self.tool("e2fsck", "-fn", image=path, check=False).returncode, 0)
            self.made[key] = path.read_bytes()
        path.write_bytes(self.made[key])

    def run_mount(self, **env):
        root = self.root
        (root / "trace").write_text("")
        (root / "writes").unlink(missing_ok=True)
        environment = dict(os.environ, PATH=f"{root / 'bin'}:{os.environ['PATH']}", OOS_BOARD_FILE="./board",
                           TMPDIR=str(root / "tmp"), CUT="", DATA_JOURNAL="", LC_ALL="C")
        environment.update(env)
        result = subprocess.run(["sh", "script"], cwd=root, env=environment, capture_output=True, text=True,
                                timeout=300)
        return result, (root / "trace").read_text().splitlines()

    def card(self):
        return (self.root / "card").read_bytes()

    def assert_whole(self, result, journal=True):
        """Mounted, clean, every file as it was written, with or without a journal."""
        out = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, out)
        self.assertEqual(self.tool("e2fsck", "-fn", image=self.root / "card", check=False).returncode, 0, out)
        self.assertEqual(journaled(self.card()), journal, out)
        for name, size in FILES.items():
            cat = self.tool("debugfs", "-R", f"cat {name}", image=self.root / "card")
            self.assertEqual(cat.stdout, blob(name, size), name)

    def test_a_first_format_has_a_journal_and_is_made_again_after_a_cut(self):
        # e2fsck only notes the call here: its preen would stamp the superblock after the format
        (self.root / "bin/e2fsck").write_text("#!/bin/sh\necho check >> trace\n")
        (self.root / "card").write_bytes(bytes(AREA))
        result, calls = self.run_mount()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(calls[-1], "mount")
        whole = self.card()
        self.assertTrue(journaled(whole))
        self.assertEqual(self.tool("e2fsck", "-fn", image=self.root / "card", check=False).returncode, 0)
        # the same UUID, seed and time make the same bytes again: the cut format is finished to them
        (self.root / "card").write_bytes(bytes(AREA))
        cut, _ = self.run_mount(CUT=f"2:{AREA // 2}")
        self.assertEqual(cut.returncode, -9, cut.stdout + cut.stderr)
        result, calls = self.run_mount()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.card(), whole)

    # The fault seen on a unit: oos-ui replaced its setup file, and the cut left the new inode written but not the
    # directory entry. ext2 cannot take that without a person; the journal holds the whole step, and the check replays
    # it.
    def test_a_cut_replace_is_replayed_with_a_journal_and_left_unmounted_without(self):
        for journal in (False, True):
            with self.subTest(journal=journal):
                card = self.root / "card"
                self.ext2(card, *(("-O", "has_journal", "-J", "size=1") if journal else ()))
                before = self.card()
                new = blob("new setup", 4000)
                (self.root / "files/new").write_bytes(new)
                (self.root / "commands").write_text("write files/new oos-ui.setup.tmp\nrm oos-ui.setup\n"
                                                    "ln oos-ui.setup.tmp oos-ui.setup\nunlink oos-ui.setup.tmp\n")
                self.tool("debugfs", "-w", "-f", "commands", image=card)
                after = self.card()
                directory = self.tool("debugfs", "-R", "blocks /", image=card).stdout.split()
                changed = [b for b in range(AREA // 1024) if before[b * 1024:(b + 1) * 1024] !=
                           after[b * 1024:(b + 1) * 1024]]
                torn = bytearray(before)
                for b in changed:
                    if str(b).encode() not in directory:
                        torn[b * 1024:(b + 1) * 1024] = after[b * 1024:(b + 1) * 1024]
                card.write_bytes(torn)
                if journal:
                    transaction = b"".join(after[b * 1024:(b + 1) * 1024] for b in changed)
                    (self.root / "files/blocks").write_bytes(transaction)
                    blocks = ",".join(map(str, changed))
                    (self.root / "commands").write_text(f"jo\njw -b {blocks} files/blocks\njc\n")
                    self.tool("debugfs", "-w", "-f", "commands", image=card)
                result, calls = self.run_mount()
                if journal:
                    self.assertEqual(calls[-1], "mount", result.stdout)
                    self.assertEqual(self.tool("debugfs", "-R", "cat oos-ui.setup", image=card).stdout, new)
                else:
                    self.assertEqual(result.returncode, 1)
                    self.assertIn("e2fsck -fp returned 4, leaving card unmounted", result.stdout)
                    self.assertNotIn("mount", calls)

    def test_an_ext2_area_gets_no_journal_without_the_setting(self):
        self.ext2(self.root / "card")
        result, calls = self.run_mount()
        self.assert_whole(result, journal=False)
        self.assertEqual([c for c in calls if not c.startswith("check")], ["mount"], result.stdout)

    def converted(self):
        """The calls of an uncut conversion of the ext2 area with FILES, which this leaves on the card."""
        self.ext2(self.root / "card")
        result, calls = self.run_mount(DATA_JOURNAL="on")
        self.assert_whole(result)
        return result, calls

    def test_the_setting_adds_the_journal_with_the_primary_superblock_last_and_once(self):
        result, calls = self.converted()
        others = [c for c in calls if not c.startswith("check")]
        writes = [c.split() for c in others if c.startswith("write")]
        self.assertEqual(others[:3], ["mount", "umount", "tune2fs"], result.stdout)
        self.assertEqual(others[3:], [" ".join(w) for w in writes] + ["mount"], result.stdout)
        self.assertEqual(writes[-1], ["write", "2", "2"])
        self.assertFalse([w for w in writes[:-1] if int(w[1]) <= 3 and int(w[1]) + int(w[2]) > 2])
        self.assertIn("adding a journal", result.stdout)
        result, calls = self.run_mount(DATA_JOURNAL="on")
        self.assert_whole(result)
        self.assertEqual([c for c in calls if not c.startswith("check")], ["mount"], result.stdout)

    # Every state a cut of the conversion leaves is one the next start's e2fsck -p takes, without a person; the files
    # stay, and the setting, still on, finishes the journal
    def test_a_cut_at_any_write_of_the_conversion_ends_with_the_journal(self):
        _, calls = self.converted()
        writes = [c.split() for c in calls if c.startswith("write")]
        # a cut before a write's first byte is the one after the previous write: only the first needs it
        cases = [(1, 0)] + [(n, int(count) * 256) for n, (_, _, count) in enumerate(writes, 1)]
        cases += [(len(writes), keep) for keep in (1, 93, 300, 600)]
        for write, keep in cases:
            with self.subTest(write=write, keep=keep):
                self.ext2(self.root / "card")
                cut, _ = self.run_mount(CUT=f"{write}:{keep}", DATA_JOURNAL="on")
                self.assertEqual(cut.returncode, -9, cut.stdout + cut.stderr)
                result, calls = self.run_mount(DATA_JOURNAL="on")
                self.assert_whole(result)
                self.assertEqual([c for c in calls if not c.startswith("check")][0], "mount", result.stdout)

    def test_an_area_with_less_than_1_mib_left_stays_ext2(self):
        self.ext2(self.root / "card", big=13_000_000)
        result, calls = self.run_mount(DATA_JOURNAL="on")
        self.assertIn("less than 1 MiB would stay free, no journal added", result.stdout)
        self.assert_whole(result, journal=False)
        self.assertFalse([c for c in calls if c.startswith("write")])


if __name__ == "__main__":
    unittest.main()
