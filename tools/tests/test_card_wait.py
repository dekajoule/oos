# SPDX-License-Identifier: GPL-2.0-or-later
"""Late card discovery uses bounded event-driven test waits, without real sleeps."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class CardWait(unittest.TestCase):
    def test_both_startup_paths_wait_for_late_nodes_and_stop_when_absent(self):
        for name in ("oos-oneshot", "oos-mount-data"):
            for appears in (True, False):
                with self.subTest(name=name, appears=appears), tempfile.TemporaryDirectory() as d:
                    root = Path(d)
                    node = root / "card"
                    count = root / "count"
                    trace = root / "trace"
                    source = (ROOT / "rootfs/initramfs/bin" / name).read_text()
                    if name == "oos-mount-data":
                        source = source[:source.index('[ "$(cat $S/start)"')]
                        source = source.replace("P=/dev/mmcblk0p1", f"P={node}").replace("[ -b $P ]", "[ -f $P ]")
                        source += '\necho ready > "$TRACE"\n'
                    board = root / "board"
                    board.touch()
                    for program, body in {
                        "sleep": 'n=$(cat "$COUNT" 2>/dev/null || echo 0); n=$((n+1)); echo "$n" > "$COUNT"; '
                                 '[ "$APPEARS" = yes ] && [ "$n" = 2 ] && touch "$OOS_DEV"; exit 0',
                        "update": 'echo ready > "$TRACE"',
                    }.items():
                        path = root / program
                        path.write_text("#!/bin/sh\n" + body + "\n")
                        path.chmod(0o700)
                    script = root / "script"
                    script.write_text(source)
                    env = dict(os.environ, PATH=str(root) + ":" + os.environ["PATH"], OOS_DEV=str(node),
                               OOS_UPDATE=str(root / "update"), OOS_LOG=str(root / "log"),
                               OOS_BOARD_FILE=str(board), COUNT=str(count), TRACE=str(trace),
                               APPEARS="yes" if appears else "no")
                    result = subprocess.run(["sh", str(script)], env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0 if appears else 1, result.stdout + result.stderr)
                    self.assertEqual(trace.exists(), appears)
                    self.assertEqual(int(count.read_text()), 2 if appears else 50)
