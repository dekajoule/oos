# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""tools/lib/portable.sh with one hash tool at a time on PATH, as on Linux, macOS and the BSDs, and its version order
against GNU sort -V."""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
HELPER = ROOT / "tools/lib/portable.sh"
BASICS = ("awk", "cat", "tr")
DATA = bytes(range(256)) * 300

# stand-ins in the output form of each tool for stdin, for the tools this computer lacks; the real tool is tried too
FAKE = r"""#!{python}
import hashlib, sys
tool, args = sys.argv[0].rsplit("/", 1)[1], sys.argv[1:]
data = sys.stdin.buffer.read()
if tool.endswith("sum") and tool != "shasum" and not args:  # sha256sum, sha1sum
    print(hashlib.new(tool[:-3], data).hexdigest() + "  -")
elif tool == "shasum" and args[:1] == ["-a"] and len(args) == 2:
    print(hashlib.new("sha" + args[1], data).hexdigest() + "  -")
elif tool in ("sha1", "sha256") and not args:  # FreeBSD, OpenBSD, macOS
    print(hashlib.new(tool, data).hexdigest())
elif tool == "cksum" and args[:1] == ["-a"] and len(args) == 2:  # the tagged form of the BSDs
    print("%s (-) = %s" % (args[1].upper(), hashlib.new(args[1], data).hexdigest()))
elif tool == "openssl" and args[:1] == ["dgst"] and len(args) == 2:
    alg = args[1][1:]
    print("%s(stdin)= %s" % ({{"sha256": "SHA2-256"}}.get(alg, alg.upper()), hashlib.new(alg, data).hexdigest()))
else:
    sys.exit("usage")
"""
WRONG = "#!/bin/sh\ncat >/dev/null\necho 0000000000000000000000000000000000000000000000000000000000000000  -\n"


def tools_of(backend, alg):
    return {"sum": [alg + "sum"], "shasum": ["shasum"], "bsd": [alg], "cksum": ["cksum"], "openssl": ["openssl"]}[backend]


class Hashes(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.bins = 0
        (self.tmp / "a file").write_bytes(DATA)
        (self.tmp / "empty").write_bytes(b"")

    def bin_dir(self, tools=(), fakes=(), wrong=()):
        """A PATH with the basics, the real TOOLS, stand-ins for FAKES and tools that answer a wrong digest."""
        self.bins += 1
        d = self.tmp / f"bin{self.bins}"
        d.mkdir()
        for name in BASICS + tuple(tools):
            found = shutil.which(name)
            if found is None:
                return None
            (d / name).symlink_to(found)
        for name, text in [(n, FAKE.format(python=sys.executable)) for n in fakes] + [(n, WRONG) for n in wrong]:
            (d / name).write_text(text)
            (d / name).chmod(0o755)
        return str(d)

    def sh(self, path, script, stdin=b""):
        return subprocess.run(["/bin/sh", "-c", f'. "{HELPER}"; {script}'], cwd=self.tmp, env={"PATH": path},
                              input=stdin, capture_output=True, check=False)

    def paths(self, alg):
        """Each backend alone on PATH: the real tool where this computer has it, and its stand-in."""
        for backend in ("sum", "shasum", "bsd", "cksum", "openssl"):
            names = tools_of(backend, alg)
            real = self.bin_dir(tools=names)
            if real is not None:
                # a real tool is only that backend when it hashes the empty input right (cksum without -a does not)
                yield f"{backend} (real)", real
            yield f"{backend} (stand-in)", self.bin_dir(fakes=names)

    def test_every_backend_gives_the_same_digest(self):
        for alg in ("sha1", "sha256"):
            want = hashlib.new(alg, DATA).hexdigest()
            empty = hashlib.new(alg, b"").hexdigest()
            for name, path in self.paths(alg):
                with self.subTest(alg=alg, backend=name):
                    got = self.sh(path, f'oos_hash {alg} "a file"; oos_hash {alg} <"a file"; oos_hash {alg} empty')
                    if name.endswith("(real)") and got.returncode != 0 and b"no tool" in got.stderr:
                        continue  # a tool of that name without the option (cksum of macOS and Linux)
                    self.assertEqual(got.returncode, 0, got.stderr)
                    self.assertEqual(got.stdout.decode().split(), [want, want, empty])

    def test_sums_and_check_lines_are_those_of_sha256sum(self):
        for alg in ("sha1", "sha256"):
            want = hashlib.new(alg, DATA).hexdigest()
            empty = hashlib.new(alg, b"").hexdigest()
            for name, path in self.paths(alg):
                with self.subTest(alg=alg, backend=name):
                    got = self.sh(path, f"oos_sums {alg}", b"a file\nempty\n")
                    if name.endswith("(real)") and b"no tool" in got.stderr:
                        continue
                    self.assertEqual(got.returncode, 0, got.stderr)
                    self.assertEqual(got.stdout.decode(), f"{want}  a file\n{empty}  empty\n")
                    ok = self.sh(path, f"oos_check {alg}", got.stdout + f"{want.upper()} *a file\n".encode())
                    self.assertEqual(ok.returncode, 0, ok.stderr)
                    self.assertEqual(ok.stdout.decode(), "a file: OK\nempty: OK\na file: OK\n")

    def test_a_last_line_without_a_newline_counts(self):
        path = self.bin_dir(fakes=["sha256sum"])
        want, empty = hashlib.sha256(DATA).hexdigest(), hashlib.sha256(b"").hexdigest()
        sums = self.sh(path, "oos_sums sha256", b"a file\nempty")
        self.assertEqual(sums.stdout.decode(), f"{want}  a file\n{empty}  empty\n")
        ok = self.sh(path, "oos_check sha256", f"{want}  a file".encode())
        self.assertEqual((ok.returncode, ok.stdout), (0, b"a file: OK\n"), ok.stderr)
        bad = self.sh(path, "oos_check sha256", f"{want}  a file\n{want}  empty".encode())
        self.assertNotEqual(bad.returncode, 0)
        self.assertEqual(bad.stdout, b"a file: OK\nempty: FAILED\n")

    def test_check_fails_on_a_wrong_or_missing_file_and_on_no_line(self):
        path = self.bin_dir(fakes=["sha256sum"])
        empty = hashlib.sha256(b"").hexdigest()
        bad = self.sh(path, "oos_check sha256", f"{empty}  a file\n{empty}  missing\n{empty}  empty\n".encode())
        self.assertNotEqual(bad.returncode, 0)
        self.assertEqual(bad.stdout.decode(), "a file: FAILED\nmissing: FAILED\nempty: OK\n")
        none = self.sh(path, "oos_check sha256", b"\n")
        self.assertNotEqual(none.returncode, 0)
        self.assertIn(b"no checksum line", none.stderr)

    def test_a_tool_with_a_wrong_answer_is_passed_over(self):
        path = self.bin_dir(fakes=["openssl"], wrong=["sha256sum", "shasum", "sha256"])
        got = self.sh(path, 'oos_hash sha256 "a file"; echo "$oos_hash_sha256"')
        self.assertEqual(got.returncode, 0, got.stderr)
        self.assertEqual(got.stdout.decode().split(), [hashlib.sha256(DATA).hexdigest(), "openssl"])

    def test_no_tool_and_no_file_fail_without_output(self):
        for script, path in (('oos_hash sha256 "a file"', self.bin_dir()),
                             ("oos_hash sha256 missing", self.bin_dir(fakes=["sha256sum"])),
                             ("oos_hash md5 empty", self.bin_dir(fakes=["sha256sum"]))):
            with self.subTest(script=script):
                got = self.sh(path, script)
                self.assertNotEqual(got.returncode, 0)
                self.assertEqual(got.stdout, b"")

    def test_no_tool_names_the_tools_of_that_digest(self):
        for alg, others in (("sha1", "sha256"), ("sha256", "sha1")):
            with self.subTest(alg=alg):
                got = self.sh(self.bin_dir(), f"oos_hash {alg} empty")
                self.assertNotEqual(got.returncode, 0)
                message = got.stderr.decode()
                self.assertIn(f"no tool for {alg} on this computer: {alg}sum, shasum, {alg}, cksum -a or openssl",
                              message)
                self.assertNotIn(others, message)

    def test_docker_image_without_a_hash_builds_nothing(self):
        """oos_image of tools/lib/docker.sh stops at a failed hash instead of building a tag without one."""
        path = self.bin_dir(tools=["sed", "cut"])
        log = self.tmp / "docker.log"
        (Path(path) / "docker").write_text(f'#!/bin/sh\necho "$*" >> "{log}"\nexit 1\n')
        (Path(path) / "docker").chmod(0o755)
        got = self.sh(path, f'. "{ROOT}/tools/lib/docker.sh"; oos_image oos-test linux/arm64 <<EOF\nFROM @UBUNTU@\nEOF')
        self.assertNotEqual(got.returncode, 0)
        self.assertEqual(got.stdout, b"")
        self.assertIn(b"oos_image: no hash of the Dockerfile of oos-test", got.stderr)
        self.assertFalse(log.exists(), "docker was called")


# what GNU sort -uV (coreutils 9.4) prints for these lines
GNU_ORDER = [".", "..", ".hidden", "1.0~rc1", "1.0", "1.0a", "1.0rc1", "1.0.1", "1.01", "1.2~", "1.2", "1.2.tar.bz2",
             "1.2.tar.gz", "1.9.10", "1.10.0", "1.36.1", "1.37.0", "2.0+x", "2.0-rc1", "2.0_beta", "2.9", "2.11",
             "9.9p1", "10.6p2", "10.6p10"]
# versions as tools/deps-check.sh reads them from the listings of rootfs/deps.lock
RELEASES = ["1.36.1", "1.37.0", "1.4.0", "2025.88", "2026.94", "2024.86", "9.9p2", "10.6p2", "10.0p1", "10.6p1",
            "1.0.5", "1.0.4", "1.2.9", "1.2.10", "1.1.3", "1.1.10", "2.0.32", "2.0.4", "1.47.2", "1.47.10", "1.46.6",
            "2.9", "2.10", "2.11", "26.0.8", "26.0.10", "25.3.0", "1.16.2", "1.16.0", "5.82", "5.9", "2.11.0",
            "2.84.4", "2.86.0", "10.46", "10.5", "0.24.1", "0.25", "3.11.0", "3.9.0"]


class VersionSort(unittest.TestCase):
    @staticmethod
    def order(lines):
        got = subprocess.run(["/bin/sh", "-c", f'. "{HELPER}"; oos_version_sort'], input="".join(
            line + "\n" for line in lines), capture_output=True, text=True, check=True)
        return got.stdout.splitlines()

    @staticmethod
    def host_sort(lines, *flags):
        """The host's sort -V, or None when it has none (OpenBSD, NetBSD)."""
        try:
            got = subprocess.run(["sort", *flags], input="".join(line + "\n" for line in lines),
                                 capture_output=True, text=True, check=False, env=dict(os.environ, LC_ALL="C"))
        except OSError:
            return None
        return got.stdout.splitlines() if got.returncode == 0 else None

    def test_the_order_of_gnu_sort(self):
        lines = list(reversed(GNU_ORDER)) + ["1.1", "1.0", "2.11"]  # 1.1 equals 1.01; doubles count once
        self.assertEqual(self.order(lines), GNU_ORDER)
        version = subprocess.run(["sort", "--version"], capture_output=True, text=True, check=False).stdout
        if "GNU" in version:
            self.assertEqual(self.host_sort(list(reversed(GNU_ORDER)), "-uV"), GNU_ORDER)

    def test_releases_in_the_order_of_the_hosts_sort(self):
        want = self.host_sort(RELEASES, "-V")
        if want is None:
            self.skipTest("this sort has no -V")
        self.assertEqual(self.order(RELEASES), want)
        self.assertEqual(self.order(RELEASES)[-1], "2026.94")

    def test_nothing_in_nothing_out(self):
        self.assertEqual(self.order([]), [])


if __name__ == "__main__":
    unittest.main()
