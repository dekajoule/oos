# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""The sizes tools/sdcard-clone.sh computes with awk are whole numbers above 2^31 with every awk on the computer:
mawk (Debian's and Ubuntu's awk) prints such a product of print as 1.48428e+11, which [ cannot compare (#4)."""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = (ROOT / "tools/sdcard-clone.sh").read_text()
AWKS = ("mawk", "gawk", "original-awk", "nawk", "busybox", "awk")
FREE_KB = 144949218  # times 1024: 148427999232, the size in the report
DF = f"""#!/bin/sh
[ "$1" = -Pk ] || {{ echo "df $*: not -Pk" >&2; exit 2; }}
echo 'Filesystem                                    1024-blocks      Used  Available Capacity Mounted on'
echo '/dev/mapper/a-volume-group-with-a-long-name-root 999999999 1 {FREE_KB} 1% /'
"""
# mawk 1.3.3 (Debian 10, Ubuntu 20.04), where the report comes from: print writes every number with %.6g, also a
# whole one above 2^31; a stand-in for computers with another awk
MAWK133 = """#!{python}
import os, re, shutil, sys
args = sys.argv[1:]
i = next(k for k, a in enumerate(args) if not a.startswith("-") and (k == 0 or args[k - 1] not in ("-F", "-v")))
args[i] = re.sub(r"\\bprint ([^;}}]+)", r'print sprintf("%.6g", \\1)', args[i])
os.execv(shutil.which("awk", path="{path}"), ["awk"] + args)
"""
DUMPE2FS = """#!/bin/sh
printf '%s\\n' 'Block count:              36237304' 'Block size:               4096'
"""


def line(start):
    found = [l.strip() for l in SCRIPT.splitlines() if l.strip().startswith(start)]
    assert len(found) == 1, (start, found)
    return found[0]


class Sizes(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        for name, text in (("df", DF), ("dumpe2fs", DUMPE2FS)):
            (self.tmp / name).write_text(text)
            (self.tmp / name).chmod(0o755)

    def awks(self):
        tried = set()
        for name in AWKS:
            found = shutil.which(name)
            if found is None or os.path.realpath(found) in tried:
                continue
            tried.add(os.path.realpath(found))
            d = self.tmp / f"awk-{name}"
            d.mkdir()
            (d / "awk").symlink_to(found)  # busybox takes the applet from the name
            yield name, f"{d}:{self.tmp}"
        d = self.tmp / "awk-mawk133"
        d.mkdir()
        (d / "awk").write_text(MAWK133.format(python=sys.executable, path=os.environ.get("PATH", os.defpath)))
        (d / "awk").chmod(0o755)
        yield "mawk 1.3.3 stand-in", f"{d}:{self.tmp}"

    def run_sh(self, path, script):
        return subprocess.run(["/bin/sh", "-c", script], env={"PATH": path}, capture_output=True, text=True,
                              check=False)

    def test_free_bytes(self):
        for name, path in self.awks():
            with self.subTest(awk=name):
                got = self.run_sh(path, line("free_bytes() {") + "\nfree_bytes /")
                self.assertEqual(got.returncode, 0, got.stderr)
                self.assertEqual(got.stdout, f"{FREE_KB * 1024}\n")

    def test_size_of_the_file_system_in_the_container(self):
        # the line as the container's sh reads it: the script hands it over in single quotes
        fsbytes = re.sub(r"^fsbytes\(\) \{ (.*); \}$", r"\1", line("fsbytes() {"))
        for name, path in self.awks():
            with self.subTest(awk=name):
                got = self.run_sh(path, f"p=/w/part; {fsbytes}")
                self.assertEqual(got.returncode, 0, got.stderr)
                self.assertEqual(got.stdout, f"{36237304 * 4096}\n")

    def test_no_size_is_printed_with_print(self):
        """Also on a computer without mawk: the products go through printf."""
        for start in ("free_bytes() {", "fsbytes() {"):
            self.assertIn('printf \\"%.0f\\n\\"' if start == "fsbytes() {" else 'printf "%.0f\\n"', line(start))
        self.assertNotRegex(SCRIPT, r"print \$4 \* 1024|print c \* s|df -k")


if __name__ == "__main__":
    unittest.main()
