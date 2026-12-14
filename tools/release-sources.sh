#!/bin/sh
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
# release-sources.sh - the source files a release carries next to its image (THIRD-PARTY-LICENSES.md), and whether a
# release on GitHub has them. Read only; `check` needs `gh` and the network.
#   tools/release-sources.sh list          the file names and patterns, one per line
#   tools/release-sources.sh check v0.1.13 exit 1 and the missing ones when the release lacks a file
#   tools/release-sources.sh sums DIR...   `sha256  name` of the kernel base and the deps.lock archives, found in
#                                          DIR... and checked against their pinned SHA-256, as the release workflow
#                                          attests them (ADR 0103); exit 1 when one is missing or differs
# The names come from rootfs/deps.lock (the archives the image builds from) and kernel/base.sha256 (the kernel
# base). The packages taken from Ubuntu (glibc, GCC's runtime, libdrm, zlib with the GPU helper) go with their source
# packages, whose versions follow the container image: those are patterns. BusyBox is built from its line of deps.lock
# with rootfs/busybox.config, which the tree at the tag holds.
# The list is the one of this tree: check an older release from the tree at its tag.
set -eu
# the names below are patterns: no file name expansion against the current directory
set -f
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)

# pinned: `sha256 name` of the kernel base archive and of every archive of deps.lock the image builds from
pinned() {
    awk '{ sub(".*/", "", $2); print $1, $2 }' "$root/kernel/base.sha256"
    # Mesa's under either name: up to 0.1.13 it came from Ubuntu's source package, whose archive is upstream's renamed
    grep -v '^#' "$root/rootfs/deps.lock" | while read -r name ver sum url _; do
        [ -n "$name" ] || continue
        case "$name" in
        # a test tool's source, not in the image (tools/wlan-sim.sh)
        hostapd) ;;
        mesa) echo "$sum mesa_$ver.orig.tar.*|mesa-$ver.tar.*" ;;
        *) echo "$sum ${url##*/}" ;;
        esac
    done
}

names() {
    pinned | cut -d' ' -f2
    # Ubuntu source packages: description, upstream archive, Ubuntu's changes
    for p in glibc gcc-[0-9]* libdrm zlib; do
        echo "${p}_*.dsc"
        echo "${p}_*.orig.tar.*"
        echo "${p}_*.debian.tar.*"
    done
    echo SHA256SUMS
}

# has LIST PATTERN: a name of LIST matches PATTERN (alternatives divided by |)
has() {
    old_ifs=$IFS
    IFS='|'
    for alt in $2; do
        IFS=$old_ifs
        for a in $1; do
            # shellcheck disable=SC2254
            case "$a" in $alt) return 0 ;; esac
        done
        IFS='|'
    done
    IFS=$old_ifs
    return 1
}

# sha256 FILE: its SHA-256 in hex
sha256() { { sha256sum -- "$1" 2>/dev/null || shasum -a 256 -- "$1"; } | cut -d' ' -f1; }

case "${1:-}" in
list)
    names
    ;;
check)
    tag=${2:?usage: release-sources.sh check <tag>}
    assets=$(gh release view "$tag" --json assets --jq '.assets[].name')
    [ -n "$assets" ] || { echo "release-sources.sh: no files in release $tag" >&2; exit 1; }
    missing=0
    for n in $(names); do
        has "$assets" "$n" || { echo "missing in $tag: $n"; missing=1; }
    done
    [ "$missing" = 0 ] && echo "$tag: every source file is there"
    exit "$missing"
    ;;
sums)
    # only the pinned archives: the Ubuntu source packages are added to a release by hand, and a SHA256SUMS in DIR
    # is not the release's
    shift
    [ $# -gt 0 ] || { echo "usage: release-sources.sh sums DIR..." >&2; exit 2; }
    bad=0
    for line in $(pinned | tr ' ' '='); do
        want=${line%%=*}
        found=0
        for alt in $(echo "${line#*=}" | tr '|' ' '); do
            for d in "$@"; do
                set +f
                for f in "$d"/$alt; do
                    [ -f "$f" ] || continue
                    found=1
                    got=$(sha256 "$f")
                    if [ "$got" = "$want" ]; then
                        echo "$got  ${f##*/}"
                    else
                        echo "release-sources.sh: $f has SHA-256 $got, pinned $want" >&2
                        bad=1
                    fi
                done
                set -f
            done
        done
        [ "$found" = 1 ] || { echo "release-sources.sh: no file for ${line#*=}" >&2; bad=1; }
    done
    exit "$bad"
    ;;
*)
    sed -n '4,15p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
