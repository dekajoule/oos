#!/bin/sh
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
# ratchet.sh - numbers of the tree that may only go down (docs/adr/process/0037), kept in tools/ratchet.txt:
#
#   lines FILE     the lines of every Rust file with more than 2000 lines; a file without a line here has at most
#                  2000. A test module inside the file (`#[cfg(test)] mod name {` to its closing brace, both at the
#                  start of a line) is not counted, so a test never costs room.
#   allow CRATE    the lines of a crate that switch a lint off with an attribute (`#[allow(`, `#![allow(`,
#                  `#[cfg_attr(COND, allow(`) in code: not after `//`, not inside a `/* ... */` that opens and closes on
#                  the line (after a closed one it is code again); a call like `net_allow(` is no lint
#   unsafe CRATE   the lines of a crate with `unsafe` in the code: not after `//`, not inside a string or character
#                  literal of the line, not on a line of a block comment that starts with `* `
#
# and where `unsafe` may stand at all, in tools/unsafe-files.txt: one Rust file a line. A file with a counted `unsafe`
# line that the list does not name fails, so new `unsafe` goes into a file meant for it or the list is made longer by
# hand, in a pull request that says why (the maintainer's decision, as for a raised number). A file the list names
# that holds no `unsafe` any more fails too, until --lower took it out.
#
#   tools/ratchet.sh                 measure and compare with tools/ratchet.txt; exit 1 when a number differs
#   tools/ratchet.sh --lower         write the numbers that went down into tools/ratchet.txt (never one that went up)
#   tools/ratchet.sh --base COMMIT   name every number of tools/ratchet.txt that is higher than in COMMIT, or new,
#                                    and every file tools/unsafe-files.txt names that it did not name in COMMIT
#   tools/ratchet.sh --init          write the file from the tree; only when there is none yet
#
# A number that went up fails the check: make the thing smaller, or raise the number in the file by hand and say why
# in the pull request; the raise is then in the diff for everyone to see. A number that went down fails it too, so
# the file never allows more than the tree needs: run --lower. Touches no scope.
set -eu
cd "$(dirname "$0")/.."
file=tools/ratchet.txt
places=tools/unsafe-files.txt
limit=2000
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# The code of the Rust files named: each line without its comments and without the insides of its literals, so
# a `//` or a word inside one neither hides nor makes a hit. One pass, character by character, with two things kept
# from line to line: how deep a block comment is, and whether a string or a raw string is open. Every file starts
# with nothing open, so a file that ends inside a comment or a string hides nothing of the next one. The files are
# arguments, not one stream, for that reason (docs/adr/process/0086).
code() {
	[ $# -gt 0 ] || return 0
	awk '
	FNR == 1 { depth = 0; str = 0; raw = "" }
	{
		out = ""; n = length($0); i = 1
		while (i <= n) {
			c = substr($0, i, 1); d = substr($0, i, 2)
			# inside a block comment: only its end and a comment nested in it matter (Rust nests them)
			if (depth > 0) {
				if (d == "*/") { depth--; i += 2 } else if (d == "/*") { depth++; i += 2 } else i++
				continue
			}
			# inside a raw string: no escapes, it ends at a quote with as many `#` as it began with
			if (raw != "") {
				if (substr($0, i, length(raw)) == raw) { i += length(raw); raw = "" } else i++
				continue
			}
			# inside a string, also one that began on an earlier line: skip to its closing quote
			if (str) {
				if (c == "\\") i += 2; else { if (c == "\"") str = 0; i++ }
				continue
			}
			# a line comment ends the code of the line; a block comment opens here, outside any string
			if (d == "//") break
			# a block comment stands for a space where it is taken out: `unsafe/* x */fn` is two words
			if (d == "/*") { depth = 1; i += 2; out = out " "; continue }
			# a raw string opens with r, any number of `#` and a quote, where no name runs into the r (`br` and `cr`
			# are the byte and the C string forms)
			if (c == "r" && match(substr($0, i), /^r#*"/) && (i == 1 || substr($0, i - 1, 1) !~ /[A-Za-z0-9_]/ ||
			    (substr($0, i - 1, 1) ~ /[bc]/ && (i == 2 || substr($0, i - 2, 1) !~ /[A-Za-z0-9_]/)))) {
				raw = "\"" substr($0, i + 1, RLENGTH - 2); i += RLENGTH; continue
			}
			if (c == "\"") { str = 1; i++; continue }
			# a character literal, with or without an escape; a lifetime has no closing quote and stays code
			if (c == "\047") {
				if (substr($0, i + 1, 1) == "\\") {
					j = index(substr($0, i + 3), "\047")
					if (j > 0) { i += j + 3; continue }
				} else if (substr($0, i + 2, 1) == "\047") { i += 3; continue }
			}
			out = out c; i++
		}
		print out
	}' "$@"
}

# `unsafe` in the code of the Rust files named. A line that only starts with `*` is code: a product that
# rustfmt broke, or a dereference.
unsafe_lines() {
	code "$@" | grep -E '\<unsafe\>'
}

measure() {
	git ls-files '*.rs' | while IFS= read -r f; do
		n=$(awk '
			skip { if ($0 == "}") skip = 0; next }
			/^#\[cfg\(test\)\]$/ { held = 1; n++; next }
			held && /^(pub(\([a-z]+\))? )?mod [A-Za-z0-9_]+ \{$/ { held = 0; n--; skip = 1; next }
			{ held = 0; n++ }
			END { print n + 0 }' "$f")
		[ "$n" -le $limit ] || echo "$n lines $f"
	done
	for c in hal dsp ui fpgad; do
		git ls-files -- "$c" | grep '\.rs$' >"$tmp/rs"
		# an `allow` attribute in code: block comments of one line taken out first, then before any `//`
		# shellcheck disable=SC2046
		echo "$(cat $(cat "$tmp/rs") | sed -E 's#/\*([^*]|\*+[^*/])*\*+/##g' |
			grep -cE '^([^/]|/[^/])*#!?\[(allow|cfg_attr\(.*[^A-Za-z0-9_]allow)\(') allow $c"
		# shellcheck disable=SC2046
		echo "$(unsafe_lines $(cat "$tmp/rs") | wc -l | tr -d ' ') unsafe $c"
	done
}

# NUMBER KIND NAME lines -> "KIND NAME<tab>NUMBER", sorted by key
keyed() {
	awk '{ n = $1; $1 = ""; sub(/^ /, ""); print $0 "\t" n }' "$1" | sort
}

case ${1:-} in
--base)
	[ -n "${2:-}" ] || { echo "usage: $0 --base COMMIT" >&2; exit 2; }
	git show "$2:$file" >"$tmp/base" 2>/dev/null || { echo "no $file in $2: every number is new"; exit 0; }
	keyed "$tmp/base" >"$tmp/a"
	keyed "$file" >"$tmp/b"
	join -t "$(printf '\t')" -a 2 -e new -o 0,1.2,2.2 "$tmp/a" "$tmp/b" |
		awk -F '\t' '$2 == "new" { print "new: " $1 " " $3; next } $3 + 0 > $2 + 0 { print "raised: " $1 " " $2 " -> " $3 }'
	# a file the list names now and did not name in COMMIT: the maintainer's decision, like a raised number
	git show "$2:$places" >"$tmp/places" 2>/dev/null || : >"$tmp/places"
	grep -v -e '^#' -e '^$' "$tmp/places" | sort -u >"$tmp/a" || true
	{ [ -f "$places" ] && grep -v -e '^#' -e '^$' "$places" || true; } | sort -u >"$tmp/b"
	comm -13 "$tmp/a" "$tmp/b" | sed 's|^|new: unsafe may stand in |'
	exit 0
	;;
--init)
	[ ! -s "$file" ] || { echo "$file exists: numbers only go down (--lower), or are raised by hand" >&2; exit 2; }
	measure | sort -k2 >"$file"
	echo "wrote $(wc -l <"$file" | tr -d ' ') numbers to $file"
	exit 0
	;;
'' | --lower) ;;
*) echo "usage: $0 [--lower | --base COMMIT | --init]" >&2; exit 2 ;;
esac

measure | sort -k2 >"$tmp/now"
[ -f "$file" ] || : >"$file"
keyed "$file" >"$tmp/a"
keyed "$tmp/now" >"$tmp/b"
join -t "$(printf '\t')" -a 1 -a 2 -e - -o 0,1.2,2.2 "$tmp/a" "$tmp/b" >"$tmp/both"
bad=0
: >"$tmp/out"
while IFS="$(printf '\t')" read -r key was now; do
	case $key in lines\ *) floor=$limit ;; *) floor=0 ;; esac
	if [ "$now" = - ]; then
		# gone: a file at or under the limit, or removed
		if [ "${1:-}" = --lower ]; then
			echo "lowered: $key $was -> gone"
		else
			echo "down: $key $was -> at most $floor (run $0 --lower)"
			bad=1
			echo "$was $key" >>"$tmp/out"
		fi
		continue
	fi
	if [ "$was" = - ]; then
		case $key in
		lines\ *) echo "up: $key is new with $now lines, over $limit" ;;
		*) echo "up: $key is new with $now" ;;
		esac
		bad=1
		continue
	fi
	if [ "$now" -gt "$was" ]; then
		echo "up: $key $was -> $now"
		bad=1
		echo "$was $key" >>"$tmp/out"
	elif [ "$now" -lt "$was" ]; then
		if [ "${1:-}" = --lower ]; then
			echo "lowered: $key $was -> $now"
			echo "$now $key" >>"$tmp/out"
		else
			echo "down: $key $was -> $now (run $0 --lower)"
			bad=1
			echo "$was $key" >>"$tmp/out"
		fi
	else
		echo "$now $key" >>"$tmp/out"
	fi
done <"$tmp/both"
if [ "${1:-}" = --lower ]; then
	sort -k2 "$tmp/out" >"$file"
fi
# where `unsafe` stands: the files of the four crates with a counted line, against the list
for c in hal dsp ui fpgad; do
	git ls-files -- "$c" | grep '\.rs$' | while IFS= read -r f; do
		if unsafe_lines "$f" >/dev/null; then echo "$f"; fi
	done
done | sort >"$tmp/has"
# a missing list names no file; this script does not create it
{ [ -f "$places" ] && grep -v -e '^#' -e '^$' "$places" || true; } | sort -u >"$tmp/may"
comm -23 "$tmp/has" "$tmp/may" >"$tmp/new"
comm -13 "$tmp/has" "$tmp/may" >"$tmp/gone"
if [ -s "$tmp/new" ]; then
	sed "s|^|up: unsafe in |; s|\$|, which $places does not name|" "$tmp/new"
	bad=1
fi
if [ -s "$tmp/gone" ]; then
	if [ "${1:-}" = --lower ]; then
		sed 's|^|lowered: no unsafe left in |' "$tmp/gone"
		# only the lines of those files go; comments and the order of the rest stay as they are
		grep -v -x -F -f "$tmp/gone" "$places" >"$tmp/places" || true
		cat "$tmp/places" >"$places"
	else
		sed "s|^|down: no unsafe left in |; s|\$| (run $0 --lower)|" "$tmp/gone"
		bad=1
	fi
fi
[ $bad = 0 ] && echo "ratchet: $(wc -l <"$file" | tr -d ' ') numbers as recorded"
exit $bad
