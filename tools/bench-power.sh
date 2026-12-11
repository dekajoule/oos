#!/bin/sh
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
# bench-power.sh - power-cycles the bench unit, through a switchable outlet or through the scope's own Restart
# (ADR 0070, ADR 0093), so a cold start (the trial start of an update, the boot class of ADR 0052) needs nobody at
# the bench.
#
#   tools/bench-power.sh status                 whether the outlet is on (mcu: whether the scope answers)
#   tools/bench-power.sh on | off               switch it (not with mcu)
#   tools/bench-power.sh cycle [--wait S]       off, S seconds (0 to 300, default 30, the wait
#                                               wiki/Troubleshooting.md asks of a power cycle), on; mcu: the scope's
#                                               own Restart (no --wait: the MCU sets the off time)
#   ... off | cycle --to-stock                   cut also when the next power-on is not known to boot OOS (one-shot
#                                               mode, or a start not confirmed); without it the tool refuses then,
#                                               because stock has no SSH and the scope could not be reached again
#   ... on | cycle --until-started [--timeout S]
#                                               then wait until the scope has started and its start-up watcher has
#                                               judged it (down, up with a new boot id, done: about 30 s after the
#                                               power-on), print what oos-update and the start-up said, and judge
#                                               it: exit 0 for a good start; 3 for one that was not good (a trial
#                                               rolled back, a start not clean, the start-up aborted, an update
#                                               started by kexec that was not installed) or that could not be
#                                               judged (no answer, no start-up line); 1 when S seconds
#                                               (default 240) run out, naming the stage, also a watcher never seen
#   ... on | cycle --until-up [--timeout S]     the same, but end once the scope can be used (ready: the start-up
#                                               list says end and oos-ui runs; on the unit 20 s for a cycle
#                                               instead of 37), before the watcher's verdict: for everyday
#                                               restarts, not for trial starts
#
# Exit codes: 0 done; 1 the wait's time ran out; 2 refused or wrong use (nothing switched, or what is known said);
# 3 a start that was not good or could not be judged.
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
wait_given=0
until_started=0
until_up=0
to_stock=0
timeout=240
timeout_given=0
unsure=0
cmd=${1:-}
[ $# = 0 ] || shift
while [ $# -gt 0 ]; do
	case $1 in
	--force) force=1 ;;
	--wait) wait=${2:?--wait needs seconds}; wait_given=1; shift ;;
	--until-started) until_started=1 ;;
	--until-up) until_up=1 ;;
	--to-stock) to_stock=1 ;;
	--timeout) timeout=${2:?--timeout needs seconds}; timeout_given=1; shift ;;
	*) stop "unknown option $1" ;;
	esac
	shift
done
# whole seconds without a leading zero, which the shell's arithmetic would read as octal
case $wait in '' | *[!0-9]* | 0?*) stop "--wait takes whole seconds" ;; esac
case $timeout in '' | *[!0-9]* | 0?*) stop "--timeout takes whole seconds" ;; esac
[ $to_stock = 0 ] || { [ $until_started = 0 ] && [ $until_up = 0 ]; } ||
	stop "--to-stock with a wait for the start: stock has no SSH, its start cannot be watched from here"
[ $until_started = 0 ] || [ $until_up = 0 ] || stop "--until-up or --until-started, not both"
[ $timeout_given = 0 ] || [ $until_started = 1 ] || [ $until_up = 1 ] ||
	stop "--timeout goes with --until-started or --until-up"
[ $force = 0 ] || [ "$cmd" = off ] || [ "$cmd" = cycle ] || stop "--force goes with off or cycle, where a cut follows"
# --wait is the off time of a cycle through an outlet: up to 300 s, ten times the default and more than any supply
# needs to drain; it also bounds how long the scope keeps the lock when no cut happened (the wait and a minute)
[ $wait_given = 0 ] || [ "$cmd" = cycle ] || stop "--wait goes with cycle: the time the outlet keeps the scope off"
[ "$wait" -le 300 ] || stop "--wait takes 0 to 300 seconds"
case $to_stock:$cmd in
1:off | 1:cycle | 0:*) ;;
*) stop "--to-stock goes with off or cycle, where a cut follows" ;;
esac

# scope COMMAND: COMMAND on the scope over SSH, strict about its host key, one connection of its own (no shared
# master: the end of the session is what lets the lock go); `ct` seconds to connect. Its input is the caller's: the
# callers give it /dev/null, the lock session its FIFO, the mcu restart its script.
ct=10
scope() {
	ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o ControlPath=none -o ConnectTimeout="$ct" \
		-o ServerAliveInterval=2 -o ServerAliveCountMax=3 -p "${OOS_SSH_PORT:-22}" \
		${OOS_SSH_IDENTITY:+-i "$OOS_SSH_IDENTITY"} "root@$OOS_SCOPE" "$@"
}

# http URL: the outlet's answer on stdout
http() {
	curl -fsS --max-time 10 "$1" 3>&- || stop "the outlet does not answer ($power)"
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
	cmd:*) "${power#cmd:}" "$1" 3>&- ;;
	mcu) ct=5 scope true </dev/null >/dev/null 2>&1 && echo on || echo off ;;
	*) stop "unknown outlet '$power' (shelly:HOST, tasmota:HOST, cmd:PROGRAM, mcu)" ;;
	esac
}

# hold the scope's update lock for the power cut through an outlet (ADR 0070): over SSH, `flock -n` on the lock every
# write of oos-update takes (docs/update.md), and inside it no oos-update may run (an install, a rollback, the start-up
# watcher). While the SSH session holds the lock no update can begin a write, so the cut cannot fall into one. The scope
# runs the commands below (`*_cmd`, `*_sh`) with its busybox, which has each of their applets (ADR 0092;
# tools/tests/test_bench_power.py checks it): images up to 0.2.3, and builds of the tree before flock was turned on in
# rootfs/busybox.config, have no flock, and the cut is refused. The lock command waits on its input, which the tool
# keeps open until it ends: then the session closes, the scope's `read` ends, and the lock goes at once, also when no
# cut followed; at the latest a minute after the wait (`read -t`), so it is held while a cycle waits, and a bench
# computer that vanishes without ending the session does not keep it for ever. The lock, the outlet's off while it is
# held, the refusal while another session holds it, and the release at the end ran on the unit (2026-11-29, with a
# stand-in outlet, as `flock FILE -c`); in the form below, on descriptor 9, the lock, the off while it is held, the
# refusal while another session holds it, the refusals when the next power-on boots stock, and the release at once
# (2026-12-01). --force only for a scope that does not answer at all; a scope that answers and is busy is never cut.
lock=/oos/update/state.lock
# the next power-on must be known to boot OOS (oos-update status reads the boot magic, fpgad/src/bin/oos-update.rs; it
# takes no lock; 10 s at most), else the cut may start stock, which has no SSH: exit 8, nothing switched; --to-stock
# leaves the check out. grep reads all of its answer: an oos-update before #735 panics when its reader closes early
next_cmd='timeout 10 /bin/oos-update status --quick 9<&- | grep "next power-on: OOS" >/dev/null || exit 8;'
[ $to_stock = 0 ] || next_cmd=
bound=$((wait + 60))
# The scope's shell holds the lock itself, on descriptor 9, and closes it for the programs it starts (`9<&-`): what
# they leave behind cannot keep it. busybox timeout does leave its watcher for up to a second, and with `flock FILE
# -c` that watcher kept the lock after a refusal (seen on the unit, 2026-12-01).
busy_cmd='if pidof oos-update; then ps | grep -q "[o]os-update watch" && echo watching; echo busy; exit 3; fi;'
lock_cmd="[ -r $lock ] && exec 9<$lock && flock -n 9 || exit 1; $busy_cmd $next_cmd echo held; read -t $bound _"
tmp=
held=
holder=
hold() {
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
			grep -qx watching "$held" && stop "$watching"
			grep -qx busy "$held" && stop "oos-update runs on the scope: wait until it is done"
			[ $rc != 8 ] || stop "$stock"
			if [ $rc = 255 ]; then
				[ $force = 1 ] && { echo "the scope does not answer: --force, cutting anyway" >&2; holder=; return 0; }
				stop "the scope does not answer: it may be installing an update (--force once that is ruled out)"
			fi
			stop "the update lock of the scope is taken, or flock or the lock file is missing there (exit $rc)"
		fi
		sleep 1 3>&-
		i=$((i + 1))
	done
	stop "the scope did not take its update lock within 20 s"
}
# the lock must still be held at the moment of the cut: its session may have ended in between
still_held() {
	[ $force = 1 ] && [ -z "$holder" ] && return 0
	kill -0 "$holder" 2>/dev/null || stop "the update lock session ended before the cut: nothing switched"
}
# end the SSH session that holds the lock: its input closes, so the scope lets the lock go (after a cut it is gone)
release() {
	[ -z "$tmp" ] || exec 3>&-
	[ -z "$holder" ] || kill "$holder" 2>/dev/null || true
	[ -z "$tmp" ] || rm -rf "$tmp"
	tmp= holder=
}
trap release EXIT

# The restart through the front-panel MCU, as OOS's own Restart does it (ui/src/main.rs `power`), in one SSH session
# that holds the update lock while it runs, so the cut cannot fall outside it: no oos-update may run; dho boards only
# (the frame is that front panel's); the card brought to a clean state (/bin/oos-data-close close: the stick
# unmounted, everything synced, /oos read only), and nothing sent when that fails; then the restart frame
# FA 05 03 3C AF (docs/protocols/board.md 8.3), written to the MCU's port with a write-only open, which
# docs/protocols/frontpanel.md allows beside oos-ui. The port's speed is set by oos-ui when it opens it; the tool
# assumes oos-ui has run in this boot (not verified on hardware without it). If the power has not gone after 3 s, /oos
# is writable again and the tool fails. A second implementation of oos-ui's power path (ADR 0093 says why).
# `sh -s` reads the script while it runs, so all of it sits in one function called last: the shell has read it whole
# before any of it runs, and with HUP and PIPE ignored a session that drops after the card was closed cannot stop it
# half-way: the frame goes, or the card is writable again. Verified on the unit (DHO924S, 2026-12-01): after the SSH
# client was killed, a script with this trap that wrote a line still ran to its end; without it, the write ended it
# (SIGPIPE). Dropbear sent no HUP: a script that did not write ran to its end either way. `sent` follows the frame's
# write, so the tool knows the difference between the two.
# right after a start only the start-up watcher runs: until it has judged the start, nothing is cut (and in persist
# mode OOS is selected again only then)
watching="the start-up watcher of the last start still runs on the scope (it ends some 30 s after the power-on, when"
watching="$watching it has judged the start; --until-up returns before that): try again then"
stock="the next power-on is not known to boot OOS (oos-update status did not say so: one-shot mode, a start not"
stock="$stock confirmed, or the card not readable): nothing switched; --to-stock to cut anyway"
mcu_cmd="sh -s"
restart_sh=$(cat <<'EOF'
trap '' HUP PIPE
restart() {
	[ -r /oos/update/state.lock ] && exec 9</oos/update/state.lock && flock -n 9 || exit 1
	if pidof oos-update; then ps | grep -q "[o]os-update watch" && echo watching; echo busy; exit 3; fi
	echo held
	grep -qx OOS_BOARD=dho /etc/oos-board || { echo "not a dho board"; exit 4; }
	[ "$to_stock" = 1 ] || timeout 10 /bin/oos-update status --quick 9<&- | grep "next power-on: OOS" >/dev/null ||
		{ echo "not OOS"; exit 8; }
	/bin/oos-data-close close 9<&- || { echo "the card could not be closed"; exit 6; }
	echo closed
	printf '\372\005\003\074\257' >/dev/ttyS0 || {
		echo "the frame could not be written"
		/bin/oos-data-close reopen 9<&- || echo "the card could not be made writable again"
		exit 9
	}
	echo sent
	sleep 3
	/bin/oos-data-close reopen 9<&- || { echo "the card could not be made writable again"; exit 7; }
	echo "not restarted"
	exit 5
}
restart
EOF
)
mcu_restart() {
	rc=0
	out=$(printf 'to_stock=%s\n%s\n' "$to_stock" "$restart_sh" | ct=10 scope "$mcu_cmd" 2>&1) || rc=$?
	printf '%s\n' "$out" | grep -v -e '^held$' -e '^closed$' -e '^sent$' -e '^busy$' -e '^watching$' -e '^[0-9 ]*$' \
		>&2 || true
	case $rc in
	255)
		# a dropped session counts as the cut only after the scope said the frame was written
		printf '%s\n' "$out" | grep -qx held || stop "mcu: the scope does not answer: nothing known to be sent"
		printf '%s\n' "$out" | grep -qx closed ||
			stop "mcu: the session ended before the card was closed: not known whether the restart was sent"
		# after `closed` without `sent` the scope finishes by itself: the restart, or the card writable again after
		# 3 s. A good restart lands here too when the cut ends the session before `sent` arrives. The boot id tells:
		# a wait goes on and settles it; without one the tool names the boot id from before.
		if ! printf '%s\n' "$out" | grep -qx sent; then
			if [ $watch = 0 ]; then
				how="its boot id was $old: if /proc/sys/kernel/random/boot_id on the scope now says something else, it restarted"
				[ -n "$old" ] || how="its uptime tells: /proc/uptime on the scope under a minute means it restarted"
				stop "mcu: the session ended after the card was closed: not known whether the restart was sent. The" \
					"scope finishes by itself (the restart, or the card writable again after 3 s); $how"
			fi
			unsure=1
			echo "mcu: the session ended after the card was closed: not known yet whether the restart was sent;" \
				"the wait tells (a new boot id)" >&2
			return 0
		fi
		echo "restart sent: the session ended after the frame was written, as the cut ends it" \
			"(--until-started or --until-up confirm the start)"
		;;
	1) stop "mcu: the update lock of the scope is taken, or flock or the lock file is missing there" ;;
	3)
		printf '%s\n' "$out" | grep -qx watching && stop "mcu: $watching"
		stop "mcu: oos-update runs on the scope: wait until it is done"
		;;
	4) stop "mcu: not a dho board (the restart frame is the dho front panel's)" ;;
	5) stop "mcu: the MCU did not cut the power within 3 s; the card is writable again, the USB stick stays unmounted" ;;
	6) stop "mcu: the card could not be closed (/oos busy): nothing sent" ;;
	8) stop "mcu: $stock" ;;
	9) stop "mcu: the restart could not be written to the MCU's port: no cut (the scope's lines above say whether" \
		"the card is writable again)" ;;
	7) stop "mcu: the MCU did not cut the power, and /oos could not be made writable again: it stays read-only" \
		"(or unmounted) until the next start; the USB stick stays unmounted" ;;
	*) stop "mcu: the restart was not sent (exit $rc)" ;;
	esac
}

# waiting for the start: the boot id tells a new start from the old one; the start-up check has ended when its
# watcher (`oos-update watch`) has been seen and is gone (a start whose watcher was never seen is not done: the time
# runs out); then what oos-update and the start-up said is printed and judged, and without an answer that holds the
# start-up's line the start could not be judged (exit 3). The probe's output counts whatever its exit status (`grep -c`
# gives 1 for a count of 0); a session that did not connect prints nothing.
id_cmd='cat /proc/sys/kernel/random/boot_id'
probe_cmd='cut -d. -f1 /proc/uptime; ps | grep -c "[o]os-update watch" || true'
verdict_cmd='dmesg | grep "oos-update:" | sed "s/^.*oos-update: /oos-update: /"; cat /tmp/oos-update.notice 2>/dev/null'
startup_cmd='tail -n 1 /tmp/oos-boot.status 2>/dev/null | sed "s/^/start-up: /"'
# --until-up ends earlier, once the scope can be used: the start-up list's last state is `end` and oos-ui runs (the
# traces are on the screen); its watcher confirms the start when oos-ui has run stably for 20 s (UI_STABLE_S,
# hal/src/update/mod.rs), which --until-started waits for. A start-up that ends in `abort` gives exit 3.
ready_cmd='tail -n 1 /tmp/oos-boot.status 2>/dev/null | cut -f2; pidof oos-ui >/dev/null && echo ui || echo -'
# judge VERDICT: print what oos-update and the start-up said, and stop with exit 3 when the start was not good or could
# not be judged (no answer, no start-up line)
judge() {
	printf '%s\n' "$1" | sed 's/^/  /'
	if ! printf '%s\n' "$1" | grep -q '^start-up: '; then
		echo "bench-power.sh: the start could not be judged (no answer, or no start-up line)" >&2
		exit 3
	fi
	# the failure lines of oos-update (fpgad/src/bin/oos-update.rs, hal/src/update/), by their phrases: "failed its first
	# start", "rollback FAILED", "rolled back from A to B", "start not clean", "oos-ui stopped by hand", "update
	# reconciliation failed", "not installed" (a start by kexec without /oos or package, or one that did not finish),
	# "nothing installed" (a kexec start that was refused), "its install failed" (a start by kexec whose install
	# failed), and a start-up that ends in abort. A bare "restored" or "failed" is no failure: a healthy start may log
	# it some day (tools/tests/test_bench_power.py has the lines)
	failures='failed its first start|rollback failed|rolled back|start not clean|stopped by hand'
	failures="$failures|reconciliation failed|not installed|nothing installed|install failed|^start-up:.*abort"
	if printf '%s\n' "$1" | grep -qiE "$failures"; then
		echo "bench-power.sh: the start was not good" >&2
		exit 3
	fi
}
started() {
	old=$1
	goal=done
	[ $until_up = 0 ] || goal=ready
	t0=$(date +%s)
	stage=down
	[ -n "$old" ] || stage=up
	seen=0
	ct=3
	while :; do
		el=$(($(date +%s) - t0))
		if [ "$el" -ge "$timeout" ]; then
			[ $stage != done ] || [ $seen = 1 ] || stage="done (the start-up watcher was never seen)"
			echo "bench-power.sh: still waiting for: $stage, after $timeout s" >&2
			[ $unsure = 0 ] || [ "$stage" != down ] || echo "bench-power.sh: no new start, so the restart was not sent;" \
				"the card is writable again unless oos-data-close failed (then /oos is read-only until the next start)" >&2
			exit 1
		fi
		case $stage in
		down | up)
			id=$(scope "$id_cmd" </dev/null 2>/dev/null) || id=
			if [ $stage = down ] && [ "$id" != "$old" ]; then
				echo "down  $el s"
				stage=up
			fi
			if [ $stage = up ] && [ -n "$id" ] && [ "$id" != "$old" ]; then
				echo "up    $el s"
				stage=$goal
			fi
			;;
		ready)
			st=$(scope "$ready_cmd" </dev/null 2>/dev/null) || :
			set -f
			set -- $st
			set +f
			if [ $# = 2 ] && { [ "$1" = abort ] || { [ "$1" = end ] && [ "$2" = ui ]; }; }; then
				[ "$1" = abort ] || echo "ready $el s"
				said=$(scope "$verdict_cmd; $startup_cmd" </dev/null 2>/dev/null) || said=
				judge "$said"
				[ "$1" != abort ] || { echo "bench-power.sh: the start-up aborted" >&2; exit 3; }
				echo "  the start-up watcher confirms the start about 20 s later (--until-started waits for it)"
				return 0
			fi
			;;
		done)
			st=$(scope "$probe_cmd" </dev/null 2>/dev/null) || :
			set -f
			set -- $st
			set +f
			if [ $# = 2 ] && case $1$2 in *[!0-9]*) false ;; esac; then
				[ "$2" = 0 ] || seen=1
				if [ "$2" = 0 ] && [ $seen = 1 ]; then
					echo "done  $el s"
					said=$(scope "$verdict_cmd; $startup_cmd" </dev/null 2>/dev/null) || said=
					judge "$said"
					return 0
				fi
			fi
			;;
		esac
		sleep 1 3>&-
	done
}

if [ "$power" = mcu ]; then
	case $cmd in on | off) stop "mcu: no $cmd; the scope can be restarted (cycle) or asked (status), not switched" ;; esac
	[ $force = 0 ] || stop "mcu: --force does not apply; a scope that does not answer cannot be restarted by its MCU"
	[ $wait_given = 0 ] || stop "mcu: --wait does not apply; the MCU sets how long the power is off"
fi
case $cmd in
off | cycle) [ -n "${OOS_SCOPE:-}" ] || stop "OOS_SCOPE is not set: the scope cannot be asked whether an update runs" ;;
status) [ "$power" != mcu ] || [ -n "${OOS_SCOPE:-}" ] || stop "OOS_SCOPE is not set: the scope cannot be asked" ;;
esac
old=
watch=$((until_started + until_up))
if [ $watch = 1 ]; then
	[ -n "${OOS_SCOPE:-}" ] || stop "OOS_SCOPE is not set: the start cannot be watched"
	case $cmd in
	cycle)
		old=$(ct=5 scope "$id_cmd" </dev/null 2>/dev/null) || old=
		# without it the old boot could pass for the new one; --force: a scope that does not answer at all
		[ -n "$old" ] || [ $force = 1 ] ||
			stop "the scope's boot id could not be read: the wait could not tell the new start from the old one;" \
				"nothing switched"
		;;
	on)
		old=$(ct=5 scope "$id_cmd" </dev/null 2>/dev/null) || old=
		[ -z "$old" ] || stop "the scope answers already: a wait for the start with on is for a scope that is off"
		;;
	*) stop "--until-started and --until-up go with on or cycle" ;;
	esac
fi
# the boot id before an mcu restart: a wait compares with it, and a restart not known to be sent names it
[ "$cmd:$power:$watch" != cycle:mcu:0 ] || old=$(ct=5 scope "$id_cmd" </dev/null 2>/dev/null) || old=
case $cmd in
status) outlet status ;;
on) outlet on; echo on ;;
off) hold; still_held; outlet off; echo off ;;
cycle)
	if [ "$power" = mcu ]; then
		mcu_restart
	else
		hold
		still_held
		outlet off
		echo "off, on again in $wait s"
		sleep "$wait" 3>&-
		outlet on
		echo on
	fi
	;;
*) stop "usage: bench-power.sh status | on | off | cycle [--wait S] [--force] [--to-stock]" \
	"[--until-started | --until-up [--timeout S]]" ;;
esac
release
[ $watch = 0 ] || started "$old"
