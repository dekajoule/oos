# ADR 0086: `unsafe` stands only in the files a list names

- Status: proposed
- Date: 2026-11-28
- Category: process

Amends ADR 0037 (what `tools/ratchet.sh` holds).

## Context

ADR 0037 counts the lines with `unsafe` for each crate, and the number only goes down. A number says how much there
is, not where. Counted on 2026-11-28: 92 lines in 26 files; 26 of them in seven files of
`oos-hal`.

A driver for a new device needs `unsafe` for `mmap`, `ioctl` and `poll`, kept in a few files of its own. Raising
the number for it is acceptable on the condition that those lines stay in those files. With the number alone
nothing holds that: a later change can add `unsafe` to any file of the crate as long as it takes a line away
elsewhere.

## Decision

- **`tools/unsafe-files.txt` names the Rust files of the four crates that may hold `unsafe`**, one a line.
- **`tools/ratchet.sh` holds the tree to it**, with the pattern it already counts by: a file with a counted `unsafe`
  line that the list does not name fails. A file the list names that holds none any more fails too, until
  `tools/ratchet.sh --lower` took it out, so the list never allows more than the tree needs.
- **A new line in the list is the maintainer's decision**, in the pull request that needs it and says why, as for a
  raised number (ADR 0037).
- The number of lines for each crate stays as it is. The two hold different things: how much, and where.

## Alternatives

- **Only the number.** What there was; it cannot keep a promise about where.
- **A number for each file instead of for each crate.** It holds both at once, at the price of a line of
  `tools/ratchet.txt` that every small change of such a file has to touch. The place rarely changes, the amount
  often.
- **Folders instead of files.** Shorter, and wider than needed: a new
  file with `unsafe` in such a folder would pass unseen. Worth it only when the list gets long.

- **The compiler's own check:** `#![deny(unsafe_code)]` in each crate and `#[allow(unsafe_code)]` on the modules
  that may hold it. It is the stronger fence: it sees what a macro expands to, a file brought in by `#[path]` or
  `include!`, and a literal or a comment can never fool it. Not taken now, because each such module costs a line of
  `allow(`, which ADR 0037 counts and only lets go down: 26 files would raise three numbers by 26 on the day this
  lands. It can replace this list later, once the count of `allow` knows that attribute apart from a lint that is
  switched off.

## What the list does not see

The gate reads lines of the files git knows in `hal`, `dsp`, `ui` and `fpgad`. It does not compile.

- **Other folders are not scanned.** A file outside the four crates that a crate takes in with
  `#[path = "..."] mod` or `include!` brings its `unsafe` along without a hit. Nothing of the four crates does
  that today.
- **A macro carries `unsafe` out of its file.** A file the list names can export a macro whose body holds
  `unsafe`, and a file the list does not name can use it. The line with the word is in the named file, so the gate
  is content.
- **Text, not syntax.** The gate follows block comments, nested ones too, and strings from line to line, and takes
  character literals and line comments out, so a `//`, a `/*` or the word inside a literal or a comment neither
  hides nor makes a hit. A line that only starts with `*` is code. Raw strings are read as such, up to the quote
  with their own number of `#`. Every file starts with nothing open, so a file that ends inside a comment or a string
  hides nothing of the next. It does not expand macros and does not see `cfg`.

Reviews look for the first two. The compiler's check above closes all three.

## Consequences

- New `unsafe` goes into a file that already has some, or the pull request makes the list longer in plain sight.
- A file that is renamed or split has to be renamed in the list in the same pull request.
- As ADR 0037 says of the count: the pattern reads lines, not the compiler. It is a fence, not an audit; what it
  misses is named above.
- `tools/ratchet.sh --base COMMIT` names every file the list did not name in COMMIT (`new: unsafe may stand in
  FILE`), next to the raised numbers, so the review of a pull request sees a longer list without reading the diff.
- Worth a second look when most changes of the list are renames.

## References

ADR 0037; `tools/ratchet.sh`, `tools/unsafe-files.txt`, `tools/tests/test_ratchet.py`.
