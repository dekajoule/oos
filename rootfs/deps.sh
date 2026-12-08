# Copyright (C) 2026 OOS contributors
# SPDX-License-Identifier: GPL-2.0-or-later
# deps.sh - sourced by every build script that downloads a source, and by the scripts that decide whether to run them:
# the sources from rootfs/deps.lock (docs/fork/deps.md). DEPS_LOCK names the file when the caller is not in rootfs/.
#   dep_ver NAME                 the pinned version
#   dep_fetch NAME DIR           verify or fetch a cached archive in DIR, print the verified path
#   dep_stale ARTIFACT INPUT...  true when ARTIFACT is missing or was built from other inputs; an INPUT with a `/` is a
#                                file whose content counts (the build script, a source of the tree), any other INPUT
#                                is the name of a deps.lock line. The caller builds ARTIFACT again then
#   dep_stamp ARTIFACT INPUT...  record what ARTIFACT was built from (ARTIFACT.stamp), at the end of a build
# Functions keep variables to the dep_ prefix. dep_fetch runs in a subshell to keep its cleanup traps local. The
# caller sources tools/lib/portable.sh first.
command -v oos_hash >/dev/null 2>&1 || { echo "rootfs/deps.sh: source tools/lib/portable.sh first" >&2; exit 1; }
DEPS_LOCK="${DEPS_LOCK:-$here/deps.lock}"
dep_line() {
	awk -v n="$1" '!/^#/ && $1 == n { print; f = 1 } END { exit !f }' "$DEPS_LOCK" || { echo "deps.lock: no $1" >&2; return 1; }
}
dep_ver() { dep_line "$1" | awk '{ print $2 }'; }
dep_sha256() { oos_hash sha256 "$1"; }
dep_fetch() (
	dep_l=$(dep_line "$1") || return 1
	dep_sum=$(echo "$dep_l" | awk '{ print $3 }'); dep_url=$(echo "$dep_l" | awk '{ print $4 }')
	dep_t="$2/$(basename "$dep_url")"
	mkdir -p "$2" || return 1
	if [ -f "$dep_t" ] && [ "$(dep_sha256 "$dep_t")" = "$dep_sum" ]; then
		printf '%s\n' "$dep_t"
		return
	fi
	# A failed cache check may be stale if another build publishes while we hash.
	# Leave the cache path alone until we can replace it with a verified archive.
	dep_stage=$(mktemp -d "$2/.dep-fetch.XXXXXX") || return 1
	dep_part="$dep_stage/archive"
	trap 'rm -f "$dep_part"; rmdir "$dep_stage"' 0
	trap 'exit 1' HUP INT TERM
	for dep_attempt in 1 2 3; do
		if curl -fsSL --connect-timeout 20 --max-time 900 -o "$dep_part" "$dep_url" >&2; then
			break
		fi
		echo "download failed: $dep_url (attempt $dep_attempt of 3)" >&2
		[ "$dep_attempt" -lt 3 ] && rm -f "$dep_part" || return 1
	done
	[ "$(dep_sha256 "$dep_part")" = "$dep_sum" ] || {
		echo "wrong checksum: $dep_t (deps.lock $1)" >&2
		return 1
	}
	if [ -d "$dep_t" ]; then
		echo "cannot publish download: $dep_t is a directory" >&2
		return 1
	fi
	mv -f "$dep_part" "$dep_t" || return 1
	printf '%s\n' "$dep_t"
)
dep_stamp_text() {
	for dep_i in "$@"; do
		case $dep_i in
		*/*) echo "script $(dep_sha256 "$dep_i")" ;;
		*) dep_line "$dep_i" | awk '{ print $1, $2, $3 }' ;;
		esac
	done
}
dep_stale() {
	dep_a=$1; shift
	[ -e "$dep_a" ] && [ -f "$dep_a.stamp" ] || return 0
	[ "$(cat "$dep_a.stamp")" != "$(dep_stamp_text "$@")" ]
}
dep_stamp() {
	dep_a=$1; shift
	dep_stamp_text "$@" > "$dep_a.stamp"
}
