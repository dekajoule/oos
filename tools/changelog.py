#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""changelog.py: the changes not yet released are files of their own in changelog.d/, one per change (ADR 0065).

    tools/changelog.py                   print the next release's section, `## Unreleased`, with the changes in it
    tools/changelog.py --check           exit 1 when a file of changelog.d/ is not a change as below (check.sh text)
    tools/changelog.py --release X.Y.Z   write them into CHANGELOG.md as `## X.Y.Z` and remove them (the release PR)

A release candidate (`X.Y.Z-rc.N`, ADR 0119) leaves changelog.d/ as it is: its notes are what the first form prints,
and `--release` refuses it, so the final release gets every change in its section. When the newest section is
`## X.Y.Z` already (the release's pull request came before a candidate), `--release X.Y.Z` adds the changes to it, as
it adds them to `## Unreleased`, and leaves out an item that is there already: the same part and the same whole text,
all its lines, white space aside. With `## Unreleased` as well, or with `## X.Y.Z` further down, it refuses, as that
is not clear.

A change is a file `changelog.d/<short-name>.md`: a first line that names its part, one of `Added:`, `Interface:`,
`Removed:`, `Changed:`, `Fixed:`, an empty line, then one or more items (`- ` and their text, lines of at most 120
columns, the next lines of an item indented by two spaces). A pull request adds its own file, so two of them never
change the same lines; CHANGELOG.md itself changes only in the pull request of a release. The release's section goes
above the newest one, and the pull request of the release writes its first lines (`Released on ...`) by hand. Should
CHANGELOG.md still have a section `## Unreleased`, it becomes the release's, its items first, and the items of the
files go to the end of their part, in the order of the file names; a part that is missing is added in the order above.
Python's standard library only; touches nothing outside the tree.
"""
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FOLDER = "changelog.d"
LOG = "CHANGELOG.md"
PARTS = ("Added:", "Interface:", "Removed:", "Changed:", "Fixed:")
UNRELEASED = "## Unreleased"
WIDTH = 120


def fragments(root):
    """[(name, part, [line, ...])] of the files of changelog.d/, by name; ValueError for one that is not a change."""
    folder = os.path.join(root, FOLDER)
    out = []
    for name in sorted(os.listdir(folder)) if os.path.isdir(folder) else []:
        if name == "README.md" or not name.endswith(".md"):
            continue
        with open(os.path.join(folder, name), encoding="utf-8") as f:
            text = f.read()
        out.append((name,) + parse(name, text))
    return out


def parse(name, text):
    """(part, the lines of its items) of one change; ValueError naming what is wrong."""
    if not text.endswith("\n"):
        raise ValueError("%s/%s: no newline at the end" % (FOLDER, name))
    lines = text.rstrip("\n").split("\n")
    if lines[0] not in PARTS:
        raise ValueError("%s/%s: the first line is not one of %s" % (FOLDER, name, " ".join(PARTS)))
    if len(lines) < 3 or lines[1] != "" or not lines[2].startswith("- ") or not lines[2][2:].strip():
        raise ValueError("%s/%s: an empty line, then an item (`- ...`), after the part" % (FOLDER, name))
    items = lines[2:]
    for k, line in enumerate(items, 3):
        if len(line) > WIDTH:
            raise ValueError("%s/%s:%d: longer than %d columns" % (FOLDER, name, k, WIDTH))
        if line and not (line.startswith("- ") or line.startswith("  ")):
            raise ValueError("%s/%s:%d: neither an item (`- `) nor its next line (two spaces)" % (FOLDER, name, k))
        if line and not line[2:].strip():
            raise ValueError("%s/%s:%d: an item or its next line without text" % (FOLDER, name, k))
    return lines[0], items


def merged(section, changes):
    """The lines of `## Unreleased` (without its heading) with the items of `changes` at the end of their parts."""
    lines = list(section)
    for _, part, items in changes:
        if part in lines:
            at = lines.index(part) + 1
            while at < len(lines) and lines[at] not in PARTS and not lines[at].startswith("## "):
                at += 1
            while at > 0 and lines[at - 1] == "":
                at -= 1
            lines[at:at] = items
        else:
            later = [lines.index(p) for p in PARTS[PARTS.index(part) + 1:] if p in lines]
            at = min(later) if later else len(lines)
            while at > 0 and lines[at - 1] == "" and not later:
                at -= 1
            lines[at:at] = ([""] if at and lines[at - 1] != "" else []) + [part, ""] + items + [""]
    while lines and lines[-1] == "":
        lines.pop()
    return lines


def split(text):
    """(before, the lines of `## Unreleased` without its heading, after) of CHANGELOG.md; without that section, the
    lines before the newest release, none, and the rest."""
    lines = text.rstrip("\n").split("\n")
    if UNRELEASED not in lines:
        start = next((k for k, line in enumerate(lines) if line.startswith("## ")), len(lines))
        return lines[:start], [], lines[start:]
    start = lines.index(UNRELEASED)
    end = next((k for k in range(start + 1, len(lines)) if lines[k].startswith("## ")), len(lines))
    section = lines[start + 1:end]
    while section and section[0] == "":
        section.pop(0)
    while section and section[-1] == "":
        section.pop()
    return lines[:start], section, lines[end:]


def grouped(items):
    """The lines of `items` as one list per item: its `- ` line and the lines after it up to the next item."""
    out = []
    for line in items:
        if line.startswith("- ") or not out:
            out.append([])
        out[-1].append(line)
    return out


def words(item):
    """An item's text without the `- `, its lines joined, white space as single spaces: what two items compare by."""
    return " ".join(" ".join(item)[2:].split())


def entries(lines):
    """[(part, words of the item)] of every item in the lines of a section. An item goes on over empty lines, as
    `parse` lets it, up to the next item, part or other line."""
    out, part, item = [], None, None
    for line in lines + ["## end"]:
        if item and line and not line.startswith("  "):
            out.append((part, words(item)))
            item = None
        if line in PARTS:
            part = line
        elif line.startswith("- "):
            item = [line]
        elif item:
            item.append(line)
    return out


def released(text, changes, version):
    """The lines of CHANGELOG.md with `changes` in the section `## version`: a new section above the newest release,
    or the newest section when it is that version already. ValueError when that is not clear."""
    lines = text.rstrip("\n").split("\n")
    head = "## " + version
    if head not in lines:
        before, section, after = split(text)
        return before + [head, ""] + merged(section, changes) + ([""] + after if after else [])
    start = lines.index(head)
    if UNRELEASED in lines:
        raise ValueError("%s has both %s and %s: move one into the other by hand" % (LOG, UNRELEASED, head))
    if lines.count(head) > 1 or start != next(k for k, line in enumerate(lines) if line.startswith("## ")):
        raise ValueError("%s is not the newest section of %s, or there twice: a release that is out stays as it is"
                         % (head, LOG))
    end = next((k for k in range(start + 1, len(lines)) if lines[k].startswith("## ")), len(lines))
    section = lines[start + 1:end]
    while section and section[0] == "":
        section.pop(0)
    while section and section[-1] == "":
        section.pop()
    there = set(entries(section))
    fresh = []
    for name, part, items in changes:
        keep = [line for item in grouped(items) if (part, words(item)) not in there for line in item]
        if keep:
            fresh.append((name, part, keep))
    return lines[:start] + [head, ""] + merged(section, fresh) + ([""] + lines[end:] if end < len(lines) else [])


def main(argv):
    args = argv[1:]
    try:
        changes = fragments(ROOT)
        if args == ["--check"]:
            print("changelog: %d changes in %s, each one as it should be" % (len(changes), FOLDER))
            return 0
        with open(os.path.join(ROOT, LOG), encoding="utf-8") as f:
            before, section, after = split(f.read())
        lines = merged(section, changes)
        if not args:
            print("\n".join([UNRELEASED, ""] + lines))
            return 0
        if len(args) == 2 and args[0] == "--release" and re.fullmatch(r"\d+\.\d+\.\d+-rc\.\d+", args[1]):
            raise ValueError("%s is a release candidate: it leaves %s/ as it is, its notes are what "
                             "tools/changelog.py prints; --release is for X.Y.Z (ADR 0119)" % (args[1], FOLDER))
        if len(args) == 2 and args[0] == "--release" and re.fullmatch(r"\d+\.\d+\.\d+", args[1]):
            with open(os.path.join(ROOT, LOG), encoding="utf-8") as f:
                out = released(f.read(), changes, args[1])
            with open(os.path.join(ROOT, LOG), "w", encoding="utf-8") as f:
                f.write("\n".join(out) + "\n")
            for name, _, _ in changes:
                os.remove(os.path.join(ROOT, FOLDER, name))
            print("changelog: %d changes written into %s as ## %s" % (len(changes), LOG, args[1]))
            return 0
    except ValueError as e:
        print("changelog: %s" % e, file=sys.stderr)
        return 1
    print(__doc__.strip().split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
