#!/bin/sh
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
# bench-power.sh - power-cycles the bench unit, through a switchable outlet or through the scope's own Restart
# (ADR 0070, ADR 0093), so a cold start (the trial start of an update, the boot class of ADR 0052) needs nobody at
# the bench.
#
#   tools/bench-power.sh status                 whether the outlet is on (mcu: whether the scope answers)
#   tools/bench-power.sh on | off               switch it (not with mcu)
#   tools/bench-power.sh cycle [--wait S]       off, S seconds (default 30, as docs/update.md asks), on; mcu: the
#                                               scope's own Restart, whose off time the MCU sets (about 1 to 2 s)
#   ... on | cycle --until-started [--timeout S]
#                                               then wait until the scope has started and its start-up check has
#                                               ended: down, up (a new boot id), done; at most S seconds (default 240),
#                                               exit 1 after that
#
# Before `off` and `cycle` it takes the scope's update lock over SSH (OOS_SCOPE, the same key and port as
# tools/device-deploy.sh) and holds it while it cuts the power, so no update can begin to write; it refuses when an
# oos-update runs (an install, a rollback, the start-up watcher), when the lock is taken, and when the scope does not
# answer: an install started by kexec has no SSH and must not lose power. `--force` only cuts a scope that does not
# answer at all, through an outlet; ADR 0070 says when the agent may use it.
#
# The outlet, from OOS_POWER or the file local/bench.conf (a line OOS_POWER=...; local/ stays out of git):
#   shelly:HOST       a Shelly of the second generation or later, through its local RPC (Switch.Set, id 0)
#   tasmota:HOST      a plug with Tasmota (cm?cmnd=Power)
#   cmd:PROGRAM       any program that takes on, off or status and prints on or off for status
#   mcu               no outlet: the scope's front-panel MCU cuts the power and starts it again, as OOS's Restart does
#                     (docs/protocols/board.md 8.3; the board family dho); only for a scope that answers
# The commands of the Shelly and the Tasmota outlet are not yet verified on hardware: written before an outlet was at
# the bench. The update lock and the mcu restart ran on the unit (below).
set -eu
cd "$(dirname "$0")/.."
stop() {
	echo "bench-power.sh: $*" >&2
	exit 2
}
[ -n "${OOS_POWER:-}" ] || [ ! -f local/bench.conf ] ||
	OOS_POWER=$(sed -n 's/^OOS_POWER=//p' local/bench.conf | tail -1 | tr -d '"')
power=${OOS_POWER:-}
[ -n "$power" ] || stop "no outlet: set OOS_POWER or write OOS_POWER=... into local/bench.conf"
force=0
wait=30
until_started=0
timeout=240
cmd=${1:-}
[ $# = 0 ] || shift
while [ $# -gt 0 ]; do
	case $1 in
	--force) force=1 ;;
	--wait) wait=${2:?--wait needs seconds}; shift ;;
	--until-started) until_started=1 ;;
	--timeout) timeout=${2:?--timeout needs seconds}; shift ;;
	*) stop "unknown option $1" ;;
	esac
	shift
done
case $wait in '' | *[!0-9]*) stop "--wait takes whole seconds" ;; esac
case $timeout in '' | *[!0-9]*) stop "--timeout takes whole seconds" ;; esac

# scope COMMAND: COMMAND on the scope over SSH, strict about its host key; `ct` seconds to connect
ct=10
scope() {
	[ -n "${OOS_SCOPE:-}" ] || stop "OOS_SCOPE is not set: the scope cannot be asked"
	ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout="$ct" -o ServerAliveInterval=2 \
		-o ServerAliveCountMax=3 -p "${OOS_SSH_PORT:-22}" ${OOS_SSH_IDENTITY:+-i "$OOS_SSH_IDENTITY"} \
		"root@$OOS_SCOPE" "$@"
}

# http URL: the outlet's answer on stdout
http() {
	curl -fsS --max-time 10 "$1" || stop "the outlet does not answer ($power)"
}

# outlet on|off|status
outlet() {
	case $power in
	shelly:*)
		h=${power#shelly:}
		case $1 in
		status) http "http://$h/rpc/Switch.GetStatus?id=0" | grep -q '"output": *true' && echo on || echo off ;;
		on) http "http://$h/rpc/Switch.Set?id=0&on=true" >/dev/null ;;
		off) http "http://$h/rpc/Switch.Set?id=0&on=false" >/dev/null ;;
		esac
		;;
	tasmota:*)
		h=${power#tasmota:}
		case $1 in
		status) http "http://$h/cm?cmnd=Power" | grep -qi '"POWER": *"ON"' && echo on || echo off ;;
		on) http "http://$h/cm?cmnd=Power%20On" >/dev/null ;;
		off) http "http://$h/cm?cmnd=Power%20Off" >/dev/null ;;
		esac
		;;
	cmd:*) "${power#cmd:}" "$1" ;;
	mcu) ct=5 scope true >/dev/null 2>&1 && echo on || echo off ;;
	*) stop "unknown outlet '$power' (shelly:HOST, tasmota:HOST, cmd:PROGRAM, mcu)" ;;
	esac
}

# hold the scope's update lock for the power cut (ADR 0070): over SSH, `flock -n` on the lock every write of
# oos-update takes (docs/update.md), and inside it no oos-update may run (an install, a rollback, the start-up
# watcher). While the SSH session holds the lock no update can begin a write, so the cut cannot fall into one. The
# scope runs the commands below (`*_cmd`) with its busybox, which has each of their applets (ADR 0092;
# tools/tests/test_bench_power.py checks it): images up to 0.2.3, and builds of the tree before flock was turned on in
# rootfs/busybox.config, answer 127 to the lock, and the cut is refused. The lock command waits on its input, which
# the tool keeps open until it ends: then the session closes, the scope's `read` ends, and the lock goes at once,
# also when no cut followed. The lock, the outlet's off while it is held, the refusal while another session holds it,
# and the release at the end ran on the unit (2026-11-29/30, with a stand-in outlet). --force only for a scope that
# does not answer at all; a scope that answers and is busy is never cut.
lock=/oos/update/state.lock
lock_cmd="flock -n $lock -c 'if pidof oos-update; then echo busy; exit 3; fi; echo held; read -t 120 _'"
tmp=
held=
holder=
hold() {
	[ -n "${OOS_SCOPE:-}" ] || stop "OOS_SCOPE is not set: the scope cannot be asked whether an update runs"
	tmp=$(mktemp -d)
	held=$tmp/out
	mkfifo "$tmp/in"
	scope "$lock_cmd" <"$tmp/in" >"$held" 2>&1 &
	holder=$!
	exec 3>"$tmp/in" # the lock session's input, open until the tool ends (release)
	i=0
	while [ $i -lt 20 ]; do
		grep -qx held "$held" && return 0
		if ! kill -0 "$holder" 2>/dev/null; then
			rc=0
			wait "$holder" || rc=$?
			grep -qx busy "$held" && stop "oos-update runs on the scope: wait until it is done"
			if [ $rc = 255 ]; then
				[ $force = 1 ] && { echo "the scope does not answer: --force, cutting anyway" >&2; return 0; }
				stop "the scope does not answer: it may be installing an update (--force once that is ruled out)"
			fi
			stop "the update lock of the scope is taken, or flock is missing there (exit $rc)"
		fi
		sleep 1
		i=$((i + 1))
	done
	release
	stop "the scope did not take its update lock within 20 s"
}
# end the SSH session that holds the lock: its input closes, so the scope lets the lock go (after a cut it is gone)
release() {
	[ -z "$tmp" ] || exec 3>&-
	[ -z "$holder" ] || kill "$holder" 2>/dev/null || true
	[ -z "$tmp" ] || rm -rf "$tmp"
	tmp= holder=
}
trap release EXIT

# The restart through the front-panel MCU, as OOS's own Restart does it (ui/src/main.rs `power`): the card brought to
# a clean state (/bin/oos-data-close close: the stick unmounted, everything synced, /oos read only), then the restart
# frame FA 05 03 3C AF (docs/protocols/board.md 8.3), written to the MCU's port with a write-only open, which
# docs/protocols/frontpanel.md allows beside oos-ui; if the power has not gone after 3 s, /oos is writable again and
# the tool fails. A second implementation of oos-ui's power path, kept here so that every image with flock can be
# restarted without a person at the bench (ADR 0093). The frame is the dho family's: other boards are refused.
restart_cmd="grep -qx OOS_BOARD=dho /etc/oos-board || { echo not a dho board; exit 4; }; /bin/oos-data-close close; printf '\372\005\003\074\257' >/dev/ttyS0; sleep 3; /bin/oos-data-close reopen; echo not restarted; exit 5"
mcu_restart() {
	rc=0
	out=$(scope "$restart_cmd" 2>&1) || rc=$?
	case $rc in
	255) echo "restart sent: the scope's MCU cut the power" ;; # the session ended with the power
	4) stop "mcu: $out (the restart frame is the dho front panel's)" ;;
	5) stop "mcu: the MCU did not cut the power within 3 s; the card is writable again" ;;
	*) stop "mcu: the restart was not sent (exit $rc): $out" ;;
	esac
}

# waiting for the start: the boot id tells a new start from the old one; the start-up check has ended when its
# watcher (`oos-update watch`) is gone, after 15 s of uptime; its last line is printed
id_cmd='cat /proc/sys/kernel/random/boot_id'
probe_cmd='up=$(cut -d. -f1 /proc/uptime); w=$(ps | grep -c "[o]os-update watch"); l=$(dmesg | grep -E "oos-update: .*(armed for|confirmed|not judged|rolled back|start was good)" | tail -n 1); echo "$up $w ${l#*] }"'
started() {
	old=$1
	t0=$(date +%s)
	stage=down
	[ -n "$old" ] || stage=up
	ct=3
	while :; do
		el=$(($(date +%s) - t0))
		if [ "$el" -ge "$timeout" ]; then
			echo "bench-power.sh: still waiting for: $stage, after $timeout s" >&2
			exit 1
		fi
		case $stage in
		down | up)
			id=$(scope "$id_cmd" 2>/dev/null) || id=
			if [ $stage = down ] && [ "$id" != "$old" ]; then
				echo "down  $el s"
				stage=up
			fi
			if [ $stage = up ] && [ -n "$id" ] && [ "$id" != "$old" ]; then
				echo "up    $el s"
				stage=done
			fi
			;;
		done)
			st=$(scope "$probe_cmd" 2>/dev/null) || st=
			set -- $st
			if [ $# -ge 2 ] && case $1 in '' | *[!0-9]*) false ;; esac && [ "$1" -ge 15 ] && [ "$2" = 0 ]; then
				shift 2
				echo "done  $el s  ${*:-(no line from the start-up check)}"
				return 0
			fi
			;;
		esac
		sleep 1
	done
}

if [ "$power" = mcu ]; then
	case $cmd in on | off) stop "mcu: no $cmd; the scope can be restarted (cycle) or asked (status), not switched" ;; esac
	[ $force = 0 ] || stop "mcu: --force does not apply; a scope that does not answer cannot be restarted by its MCU"
fi
old=
if [ $until_started = 1 ]; then
	case $cmd in
	on | cycle) old=$(ct=5 scope "$id_cmd" 2>/dev/null) || old= ;;
	*) stop "--until-started goes with on or cycle" ;;
	esac
fi
case $cmd in
status) outlet status ;;
on) outlet on; echo on ;;
off) hold; outlet off; echo off ;;
cycle)
	hold
	if [ "$power" = mcu ]; then
		mcu_restart
	else
		outlet off
		echo "off, on again in $wait s"
		sleep "$wait"
		outlet on
		echo on
	fi
	;;
*) stop "usage: bench-power.sh status | on | off | cycle [--wait S] [--force] [--until-started [--timeout S]]" ;;
esac
release
[ $until_started = 0 ] || started "$old"
