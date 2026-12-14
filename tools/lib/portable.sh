# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
# portable.sh - sourced by the host scripts: the commands whose name or options differ between Linux, macOS, FreeBSD,
# OpenBSD and NetBSD, in one form. tools/lib/docker.sh and rootfs/deps.sh need it sourced before them. The functions
# keep their variables to the oos_ prefix: they run in the caller's shell.
#
#   oos_hash ALG [FILE]   the digest of FILE (stdin without one) in hex; ALG is sha1 or sha256. False, with nothing on
#                         stdout, when FILE cannot be read or the computer has no tool for ALG
#   oos_sums ALG          for each file named by a line of stdin the line "DIGEST  NAME", as sha256sum and shasum write
#                         it for a plain name
#   oos_check ALG         checks the "DIGEST  NAME" lines on stdin (what sha256sum -c reads), says "NAME: OK" or
#                         "NAME: FAILED" for each; false when one fails or there is none
#   oos_version_sort      the lines of stdin once each, in the order of `sort -uV` (GNU's version order, which the
#                         sort of OpenBSD and NetBSD does not have)
#
# The tool for a digest is the first of these that gives the right digest of the empty input: sha256sum or sha1sum
# (Linux, macOS, FreeBSD), shasum (Perl: macOS, most Linux), sha256 or sha1 (macOS, FreeBSD, OpenBSD), cksum -a
# (OpenBSD, NetBSD) and openssl. All compute the same digest; they differ only in the words around it, and the tool
# always reads stdin, so no file name is in its output.

oos_hash_run() { # BACKEND ALG: the output of BACKEND for the digest ALG of stdin
	case $1 in
	sum) "${2}sum" ;;
	shasum) shasum -a "${2#sha}" ;;
	bsd) "$2" ;;
	cksum) cksum -a "$2" ;;
	openssl) openssl dgst "-$2" ;;
	esac
}

oos_hash_hex() { # ALG: the first word of stdin that is a digest of ALG, in lower case
	case $1 in sha1) oos_hn=40 ;; *) oos_hn=64 ;; esac
	awk -v n="$oos_hn" '{
		for (i = 1; i <= NF; i++) {
			w = tolower($i)
			if (length(w) == n && w !~ /[^0-9a-f]/) { print w; exit }
		}
	}'
}

oos_hash_tool() { # ALG: oos_hash_ALG names the backend for ALG, chosen once per shell
	case $1 in
	sha1) [ -z "${oos_hash_sha1:-}" ] || return 0; oos_he=da39a3ee5e6b4b0d3255bfef95601890afd80709 ;;
	sha256) [ -z "${oos_hash_sha256:-}" ] || return 0
		oos_he=e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 ;;
	*) echo "oos_hash: no digest $1 (sha1 or sha256)" >&2; return 1 ;;
	esac
	for oos_hb in sum shasum bsd cksum openssl; do
		case $oos_hb in sum) oos_hc=${1}sum ;; bsd) oos_hc=$1 ;; *) oos_hc=$oos_hb ;; esac
		command -v "$oos_hc" >/dev/null 2>&1 || continue
		[ "$(oos_hash_run "$oos_hb" "$1" </dev/null 2>/dev/null | oos_hash_hex "$1")" = "$oos_he" ] || continue
		eval "oos_hash_$1=\$oos_hb"
		return 0
	done
	echo "no tool for $1 on this computer: ${1}sum, shasum, $1, cksum -a or openssl" >&2
	return 1
}

oos_hash() {
	oos_hash_tool "$1" || return 1
	eval "oos_hb=\$oos_hash_$1"
	if [ $# -gt 1 ]; then
		oos_hd=$( (oos_hash_run "$oos_hb" "$1" <"$2") | oos_hash_hex "$1")
	else
		oos_hd=$(oos_hash_run "$oos_hb" "$1" | oos_hash_hex "$1")
	fi
	[ -n "$oos_hd" ] || return 1
	printf '%s\n' "$oos_hd"
}

oos_sums() {
	oos_hash_tool "$1" || return 1
	while IFS= read -r oos_sf || [ -n "$oos_sf" ]; do  # a last line without a newline counts
		oos_sd=$(oos_hash "$1" "$oos_sf") || return 1
		printf '%s  %s\n' "$oos_sd" "$oos_sf"
	done
}

oos_check() {
	oos_hash_tool "$1" || return 1
	oos_cn=0 oos_cbad=0
	while read -r oos_cw oos_cf || [ -n "$oos_cw" ]; do
		[ -n "$oos_cw" ] || continue
		oos_cf=${oos_cf#\*}
		oos_cn=$((oos_cn + 1))
		if [ "$(oos_hash "$1" "$oos_cf")" = "$(printf '%s' "$oos_cw" | tr 'A-F' 'a-f')" ]; then
			echo "$oos_cf: OK"
		else
			echo "$oos_cf: FAILED"
			oos_cbad=1
		fi
	done
	[ "$oos_cn" -gt 0 ] || { echo "no checksum line" >&2; return 1; }
	[ "$oos_cbad" = 0 ]
}

# GNU's filevercmp: a file suffix (.tar.gz) counts only when the rest is equal, the parts without digits compare
# character by character with ~ first, then the end of the part, letters, everything else; the numbers as numbers.
# Lines it finds equal (1.01 and 1.1) count once, the first one as sort -u keeps it.
oos_version_sort() {
	python3 -I -c '
import functools, sys

def digit(c): return 48 <= c <= 57
def alpha(c): return 65 <= c <= 90 or 97 <= c <= 122
def order(c): return 0 if digit(c) else c if alpha(c) else -1 if c == 126 else c + 256

def verrevcmp(a, b):
    i = j = 0
    while i < len(a) or j < len(b):
        first = 0
        while i < len(a) and not digit(a[i]) or j < len(b) and not digit(b[j]):
            x, y = order(a[i]) if i < len(a) else 0, order(b[j]) if j < len(b) else 0
            if x != y:
                return x - y
            i, j = i + 1, j + 1
        while i < len(a) and a[i] == 48:
            i += 1
        while j < len(b) and b[j] == 48:
            j += 1
        while i < len(a) and j < len(b) and digit(a[i]) and digit(b[j]):
            first = first or a[i] - b[j]
            i, j = i + 1, j + 1
        if i < len(a) and digit(a[i]):
            return 1
        if j < len(b) and digit(b[j]):
            return -1
        if first:
            return first
    return 0

def prefix(s):
    i = p = 0
    while i < len(s):
        i += 1
        p = i
        while i + 1 < len(s) and s[i] == 46 and (alpha(s[i + 1]) or s[i + 1] == 126):
            i += 2
            while i < len(s) and (alpha(s[i]) or digit(s[i]) or s[i] == 126):
                i += 1
    return s[:p]

def filevercmp(a, b):
    if not a or not b:
        return bool(a) - bool(b)
    if a[:1] == b"." or b[:1] == b".":
        if a[:1] != b[:1]:
            return -1 if a[:1] == b"." else 1
        for s in (b".", b".."):
            if a == s or b == s:
                return (a != s) - (b != s)
    pa, pb = prefix(a), prefix(b)
    r = verrevcmp(pa, pb)
    return r if r or (pa == a and pb == b) else verrevcmp(a, b)

lines = sorted(dict.fromkeys(sys.stdin.buffer.read().splitlines()), key=functools.cmp_to_key(filevercmp))
kept = [l for k, l in enumerate(lines) if k == 0 or filevercmp(lines[k - 1], l)]
sys.stdout.buffer.write(b"".join(l + b"\n" for l in kept))
'
}
