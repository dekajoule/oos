# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""tools/ratchet.sh in a small repository made here: what counts, what fails it, and that --lower only lowers.
Needs sh, git and awk."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class Ratchet(unittest.TestCase):
    def setUp(self):
        self.repo = Path(tempfile.mkdtemp(prefix="oos-ratchet-"))
        self.addCleanup(shutil.rmtree, self.repo)
        (self.repo / "tools").mkdir()
        shutil.copy(ROOT / "tools" / "ratchet.sh", self.repo / "tools" / "ratchet.sh")
        for crate in ("hal", "dsp", "ui", "fpgad"):
            (self.repo / crate / "src").mkdir(parents=True)
            (self.repo / crate / "src" / "lib.rs").write_text("pub fn f() {}\n")
        self.big = self.repo / "ui" / "src" / "big.rs"
        self.write_big(code=2100, tests=300)
        (self.repo / "hal" / "src" / "lib.rs").write_text(
            "#[allow(dead_code)]\nfn a() {}\nfn b() { unsafe { c() } }\n// unsafe in a comment\nunsafe fn c() {}\n")
        self.places = self.repo / "tools" / "unsafe-files.txt"
        self.places.write_text("# where unsafe may stand\nhal/src/lib.rs\n")
        self.git("init", "-q")
        self.git("add", "-A")

    def write_big(self, code, tests):
        body = "".join(f"fn f{i}() {{}}\n" for i in range(code))
        module = "#[cfg(test)]\nmod tests {\n" + "".join(f"    fn t{i}() {{}}\n" for i in range(tests)) + "}\n"
        self.big.write_text(body + module)

    def git(self, *args):
        subprocess.run(("git", "-C", str(self.repo)) + args, check=True, capture_output=True)

    def ratchet(self, *args):
        out = subprocess.run(["sh", "tools/ratchet.sh", *args], cwd=self.repo, capture_output=True, text=True)
        return out.returncode, out.stdout + out.stderr

    def numbers(self):
        return dict(line.split(" ", 1)[::-1] for line in (self.repo / "tools" / "ratchet.txt").read_text().splitlines())

    def test_what_counts(self):
        self.assertEqual(self.ratchet("--init")[0], 0)
        n = self.numbers()
        self.assertEqual(n["lines ui/src/big.rs"], "2100", "the test module inside the file is not counted")
        self.assertEqual(n["allow hal"], "1")
        self.assertEqual(n["unsafe hal"], "2", "not the one in a comment")
        self.assertNotIn("lines hal/src/lib.rs", n)
        self.assertEqual(self.ratchet()[0], 0)

    def test_only_lint_attributes_count_as_allow(self):
        (self.repo / "ui" / "src" / "lib.rs").write_text(
            "#![allow(clippy::x)]\n"
            "#[cfg_attr(not(test), allow(dead_code))]\n"
            "pub struct Lock(#[allow(dead_code)] u8);\n"
            "fn net_allow() {}\n"
            "fn g() { set_net_allow(\"x\"); allow(1); }\n"
            "#[cfg_attr(test, must_use)]\n"
            "// #[allow(dead_code)] in a comment\n")
        self.assertEqual(self.ratchet("--init")[0], 0)
        self.assertEqual(self.numbers()["allow ui"], "3", "the three attributes, not the calls or the comment")

    def test_up_fails_and_a_test_costs_nothing(self):
        self.ratchet("--init")
        self.write_big(code=2100, tests=900)
        self.assertEqual(self.ratchet()[0], 0, "more tests in the file")
        self.write_big(code=2101, tests=300)
        code, out = self.ratchet()
        self.assertEqual(code, 1)
        self.assertIn("up: lines ui/src/big.rs 2100 -> 2101", out)
        self.assertEqual(self.ratchet("--lower")[0], 1, "--lower does not raise")
        self.assertEqual(self.numbers()["lines ui/src/big.rs"], "2100")

    def test_down_fails_until_lowered(self):
        self.ratchet("--init")
        self.write_big(code=2050, tests=300)
        code, out = self.ratchet()
        self.assertEqual(code, 1)
        self.assertIn("down: lines ui/src/big.rs 2100 -> 2050", out)
        self.assertEqual(self.ratchet("--lower")[0], 0)
        self.assertEqual(self.numbers()["lines ui/src/big.rs"], "2050")
        self.assertEqual(self.ratchet()[0], 0)
        self.write_big(code=1900, tests=300)
        self.assertEqual(self.ratchet("--lower")[0], 0)
        self.assertNotIn("lines ui/src/big.rs", self.numbers(), "at or under the limit: no line")

    def test_a_new_large_file_and_a_new_allow(self):
        self.ratchet("--init")
        other = self.repo / "dsp" / "src" / "other.rs"
        other.write_text("".join(f"fn g{i}() {{}}\n" for i in range(2001)))
        self.git("add", "-A")
        code, out = self.ratchet()
        self.assertEqual(code, 1)
        self.assertIn("lines dsp/src/other.rs is new with 2001 lines", out)
        other.unlink()
        self.git("add", "-A")
        (self.repo / "dsp" / "src" / "lib.rs").write_text("#[allow(unused)]\npub fn f() {}\n")
        code, out = self.ratchet()
        self.assertEqual(code, 1)
        self.assertIn("up: allow dsp 0 -> 1", out)
        # inside a block comment of one line it is no attribute; after a closed one it is code again
        (self.repo / "dsp" / "src" / "lib.rs").write_text(
            "/* #[allow(unused)] */ pub fn f() {}\n/* note */ #[allow(dead_code)]\npub fn g() {}\n")
        code, out = self.ratchet()
        self.assertIn("up: allow dsp 0 -> 1", out)

    def test_init_only_once(self):
        self.assertEqual(self.ratchet("--init")[0], 0)
        self.assertEqual(self.ratchet("--init")[0], 2)

    def test_unsafe_only_in_the_listed_files(self):
        self.ratchet("--init")
        self.assertEqual(self.ratchet()[0], 0)
        # a new file with unsafe, the crate's number raised by hand: the list still stops it
        other = self.repo / "hal" / "src" / "other.rs"
        other.write_text("pub fn g() { unsafe { h() } }\nunsafe fn h() {}\n")
        self.git("add", "-A")
        numbers = self.repo / "tools" / "ratchet.txt"
        numbers.write_text(numbers.read_text().replace("2 unsafe hal", "4 unsafe hal"))
        code, out = self.ratchet()
        self.assertEqual(code, 1)
        self.assertIn("up: unsafe in hal/src/other.rs, which tools/unsafe-files.txt does not name", out)
        # named: passes
        self.places.write_text(self.places.read_text() + "# the other one\nhal/src/other.rs\n# end\n")
        self.assertEqual(self.ratchet()[0], 0)
        # the unsafe goes, and a comment that says unsafe is no unsafe: the list has to lose the file, and --lower
        # takes its line out and leaves every comment where it stands
        other.write_text("// unsafe no more\npub fn g() {}\n")
        code, out = self.ratchet()
        self.assertEqual(code, 1)
        self.assertIn("down: no unsafe left in hal/src/other.rs", out)
        self.ratchet("--lower")
        self.assertEqual(self.places.read_text(), "# where unsafe may stand\nhal/src/lib.rs\n# the other one\n# end\n")
        self.assertEqual(self.ratchet()[0], 0)
        # without the list every file with unsafe is new, and the script does not make the list
        self.places.unlink()
        code, out = self.ratchet()
        self.assertEqual(code, 1)
        self.assertIn("up: unsafe in hal/src/lib.rs", out)
        self.assertFalse(self.places.exists())

    def test_a_literal_neither_hides_unsafe_nor_makes_one(self):
        self.ratchet("--init")
        lib = self.repo / "dsp" / "src" / "lib.rs"
        # `//` inside a string or a character literal is no comment: the unsafe behind it counts and is gated
        for line in ('let _p = "a//b"; unsafe { f() }', "let _c = '/'; let _d = '/'; unsafe { f() }",
                     'let _q = "say \\"//\\" twice"; unsafe { f() }'):
            lib.write_text("pub fn f() {\n    " + line + "\n}\n")
            code, out = self.ratchet()
            self.assertEqual(code, 1, line)
            self.assertIn("up: unsafe dsp 0 -> 1", out, line)
            self.assertIn("up: unsafe in dsp/src/lib.rs, which tools/unsafe-files.txt does not name", out, line)
        # the word inside a string, a character-literal quote before it, or on a line of a block comment is no unsafe
        lib.write_text(
            'pub fn f() -> &\'static str {\n    "not unsafe at all"\n}\n'
            "/*\n * nothing here is unsafe\n */\n"
            'pub fn g() -> (char, &\'static str) {\n    (\'"\', "unsafe")\n}\n')
        self.assertEqual(self.ratchet(), (0, "ratchet: 9 numbers as recorded\n"))
        # a dereference at the start of a line is code, not a line of a block comment
        lib.write_text("pub fn f(p: *mut u8) {\n    *unsafe { &mut *p } = 0;\n}\n")
        self.assertIn("up: unsafe dsp 0 -> 1", self.ratchet()[1])

    def test_only_a_real_block_comment_is_skipped(self):
        self.ratchet("--init")
        lib = self.repo / "dsp" / "src" / "lib.rs"
        up = "up: unsafe in dsp/src/lib.rs, which tools/unsafe-files.txt does not name"
        # code, each with one unsafe: a product rustfmt broke before its `*`, code behind the end of a block
        # comment, code behind a string that holds `/*`, and a block comment between two words
        for text in ("pub fn f(a: usize) -> usize {\n    a\n        * unsafe { g() }\n}\n",
                     "/* a\n * b\n */ pub fn f() { unsafe { g() } }\n",
                     'pub fn f() -> &\'static str {\n    let s = "/* no comment";\n    unsafe { g() };\n    s\n}\n',
                     "/* a /* nested */ still a comment */ pub fn f() { unsafe { g() } }\n",
                     "unsafe/* x */fn f() {}\n"):
            lib.write_text(text)
            code, out = self.ratchet()
            self.assertEqual(code, 1, text)
            self.assertIn("up: unsafe dsp 0 -> 1", out, text)
            self.assertIn(up, out, text)
        # no code: the word inside a block comment over several lines, with and without a `*` in front, inside a
        # nested one, and inside a string over two lines
        lib.write_text("/*\n * unsafe here\n unsafe there\n /* unsafe nested */ unsafe after it\n */\n"
                       'pub fn f() -> &\'static str {\n    "two lines\n     unsafe in the second"\n}\n')
        self.assertEqual(self.ratchet(), (0, "ratchet: 9 numbers as recorded\n"))

    def test_a_raw_string_and_the_end_of_a_file_hide_nothing(self):
        self.ratchet("--init")
        src = self.repo / "dsp" / "src"
        lib = src / "lib.rs"
        # a raw string ends at its own quote: a backslash before it is no escape, and a `"` inside one with `#` is text
        for text in ('pub fn f() {\n    let _p = r"C:\\";\n    unsafe { g() }\n}\n',
                     'pub fn f() {\n    let _p = r#"say "//" here"#; unsafe { g() }\n}\n',
                     'pub fn f() {\n    let _p = br##"a "# b"##;\n    unsafe { g() }\n}\n'):
            lib.write_text(text)
            code, out = self.ratchet()
            self.assertEqual(code, 1, text)
            self.assertIn("up: unsafe dsp 0 -> 1", out, text)
        # the word inside a raw string, also one over two lines, is no unsafe; a name that ends in r opens none
        lib.write_text('pub fn f() -> (&\'static str, &\'static str) {\n    (r"unsafe", r#"\nunsafe "quoted"\n"#)\n}\n'
                       'pub fn g(ptr: u8) -> u8 {\n    ptr\n}\n')
        self.assertEqual(self.ratchet(), (0, "ratchet: 9 numbers as recorded\n"))
        # a file that ends inside a comment hides nothing of the next file: the count goes over the files one by one
        (src / "a_open.rs").write_text("pub fn a() {}\n/* never closed\n")
        (src / "b_after.rs").write_text("pub fn b() {\n    unsafe { g() }\n}\n")
        subprocess.run(["git", "add", "-A"], cwd=self.repo, check=True)
        code, out = self.ratchet()
        self.assertEqual(code, 1)
        self.assertIn("up: unsafe dsp 0 -> 1", out)
        self.assertIn("up: unsafe in dsp/src/b_after.rs", out)

    def test_base_names_a_new_place_for_unsafe(self):
        self.ratchet("--init")
        self.git("add", "-A")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "base")
        self.assertEqual(self.ratchet("--base", "HEAD"), (0, ""))
        self.places.write_text(self.places.read_text() + "# why\nhal/src/other.rs\n")
        self.assertEqual(self.ratchet("--base", "HEAD"), (0, "new: unsafe may stand in hal/src/other.rs\n"))
        # a base without the list: every file it names is new
        self.git("rm", "-q", "--cached", "tools/unsafe-files.txt")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "no list")
        self.assertIn("new: unsafe may stand in hal/src/lib.rs\n", self.ratchet("--base", "HEAD")[1])


if __name__ == "__main__":
    unittest.main()
