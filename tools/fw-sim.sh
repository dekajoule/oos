#!/bin/sh
# Copyright (C) 2026 OOS contributors
# SPDX-License-Identifier: GPL-2.0-or-later
# fw-sim.sh - tests oos-firewall, udhcpc.script and oos-net6 (docs/network.md 6, 8) without a scope: an arm64
# container with the image's busybox, oos-conf, oos-firewall, oos-gadget, oos-mac and nft. Checks which routes count as
# prefixes on the link (IPv4 and IPv6), the ruleset (an explicit list as before, no list: this network only, with
# the USB prefix, and loaded without one), the sets `onlink4` and `onlink6` loaded in the kernel and kept up to date
# by `watch`, `reload` after a change of net.allow (the new list, the watcher stopped and started, without a list
# this network as at a start without one),
# the lease's time zone, that a DHCP lease leaves the IPv6 addresses and name servers alone, the IPv6 secret and the
# MAC address kept once in /oos and never written while /oos is read only; in a second container, `oos-net6` and
# `oos-net6 off` on the kernel's interfaces (net.ipv6 on and off). Needs Docker on an arm64 host, one finished image build (its busybox)
# and rootfs/out/nft (rootfs/build-nft.sh; OOS_OUT names another rootfs/out).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
. "$root/tools/lib/sim.sh"
native_arm64_test fw-sim.sh || exit 0
out="${OOS_OUT:-$root/rootfs/out}"
w="${TMPDIR:-/tmp}/oos-fw-sim"
rm -rf "$w"; mkdir -p "$w"
[ -x "$out/nft" ] || { echo "no $out/nft" >&2; exit 1; }
sim_busybox "$w"

cat > "$w/routes" <<'R'
default via fe80::1 dev eth0  metric 1024  expires 1790sec
2001:db8:5:7::/64 dev eth0  metric 256  expires 86390sec
2001:DB8:77::/64 dev wlan0  metric 1024
fd12:3456::/48 dev eth0  metric 256
2001:db8:99::/64 via fe80::1 dev eth0  metric 1024
fe80::/64 dev eth0  metric 256
2000::/3 dev eth0  metric 1024
2001:db8:40::/40 dev eth0  metric 1024
::1/128 dev lo  metric 256
ff00::/8 dev eth0  metric 256
unreachable ::/96 dev lo  metric 1024
R

# IPv4: a mask shorter than /16 only inside 10.0.0.0/8 or 172.16.0.0/12 (a rogue DHCP server's 0.0.0.0/1 must not
# open the scope), no route through a gateway, nothing on lo or the USB cable (its prefix passes there only), no host
# route
cat > "$w/routes4" <<'R'
default via 192.168.1.1 dev eth0  metric 202
192.168.1.0/24 dev eth0 scope link  src 192.168.1.5
10.0.0.0/8 dev wlan0 scope link  src 10.1.2.3
10.20.0.0/16 dev eth0 scope link  src 10.20.0.9
172.16.0.0/12 dev eth0 scope link
172.0.0.0/8 dev eth0 scope link
1.0.0.0/8 dev eth0 scope link
0.0.0.0/1 dev eth0 scope link
128.0.0.0/1 dev eth0 scope link
198.51.100.0/24 via 192.168.1.1 dev eth0
127.0.0.0/8 dev lo scope link
169.254.0.0/16 dev eth0 scope link  metric 1000
203.0.113.7 dev eth0 scope link
192.168.235.0/29 dev usb0 scope link  src 192.168.235.1
R

cat > "$w/rules-list" <<'R'
table inet oos_fw
delete table inet oos_fw
table inet oos_fw {
	set onlink6 {
		type ipv6_addr; flags interval; auto-merge
		elements = { 2001:db8:5:7::/64, 2001:db8:77::/64, fd12:3456::/48 }
	}
	chain input {
		type filter hook input priority filter; policy drop;
		iif lo accept
		ct state established,related accept
		ct state invalid drop
		icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-advert } ip6 hoplimit 255 accept
		udp sport 67 udp dport 68 accept
		iifname "usb*" udp sport 68 udp dport 67 accept
		iifname "usb*" ip saddr 192.168.235.0/29 accept
		ip saddr { 192.0.2.0/24 } accept
		ip6 saddr { fe80::/10 } accept
		ip6 saddr @onlink6 accept
	}
}
R

# no list: link-local and the prefixes on the link, nothing else
cat > "$w/rules-empty" <<'R'
table inet oos_fw
delete table inet oos_fw
table inet oos_fw {
	set onlink4 {
		type ipv4_addr; flags interval; auto-merge
		elements = { 10.0.0.0/8, 10.20.0.0/16, 169.254.0.0/16, 172.16.0.0/12, 192.168.1.0/24 }
	}
	set onlink6 {
		type ipv6_addr; flags interval; auto-merge
		elements = { 2001:db8:5:7::/64, 2001:db8:77::/64, fd12:3456::/48 }
	}
	chain input {
		type filter hook input priority filter; policy drop;
		iif lo accept
		ct state established,related accept
		ct state invalid drop
		icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-advert } ip6 hoplimit 255 accept
		udp sport 67 udp dport 68 accept
		iifname "usb*" udp sport 68 udp dport 67 accept
		iifname "usb*" ip saddr 192.168.235.0/29 accept
		ip saddr { 169.254.0.0/16 } accept
		ip6 saddr { fe80::/10 } accept
		ip saddr @onlink4 accept
		ip6 saddr @onlink6 accept
	}
}
R

cat > "$w/test" <<'TEST'
set -u
ok=1
fail() { echo "FAIL: $*"; ok=0; }
conf() { printf '%s\n' "$@" > /oos/system.conf; }
mkdir -p /oos/setups /etc/oos
: > /etc/oos/system.conf
export OOS_ROUTES6=/c/routes OOS_ROUTES4=/c/routes4
cp /w/routes /c/routes
cp /w/routes4 /c/routes4

echo "== prefixes on the link"
want4="10.0.0.0/8
10.20.0.0/16
169.254.0.0/16
172.16.0.0/12
192.168.1.0/24"
want="2001:db8:5:7::/64
2001:db8:77::/64
fd12:3456::/48"
got=$(/bin/oos-firewall --prefixes)
[ "$got" = "$want4
$want" ] || fail "prefixes: $got"

echo "== ruleset"
# an explicit list: the same ruleset as before an empty one meant this network only
conf "net.allow = 192.0.2.0/24 fe80::/10 onlink6"
r=$(/bin/oos-firewall --print)
[ "$r" = "$(cat /w/rules-list)" ] || fail "an explicit list: $r"
echo "$r" | grep -q 'elements = { 2001:db8:5:7::/64, 2001:db8:77::/64, fd12:3456::/48 }' || fail "set elements"
echo "$r" | grep -q 'ip6 saddr @onlink6 accept' || fail "set rule"
echo "$r" | grep -q 'ip6 saddr { fe80::/10 } accept' || fail "link-local"
echo "$r" | grep -q 'ip saddr { 192.0.2.0/24 } accept' || fail "IPv4"
echo "$r" | grep -q 'iifname "usb\*" ip saddr 192.168.235.0/29 accept' || fail "the USB prefix of oos-gadget"
conf "net.allow = 192.0.2.0/24"
/bin/oos-firewall --print | grep -q onlink6 && fail "set without onlink6"
conf "net.allow = onlink6"
/bin/oos-firewall --print | grep -q '@onlink6' || fail "onlink6 alone"
/bin/oos-firewall --print | grep -q onlink4 && fail "onlink4 with a list"
# no list, or an empty line: this network only, not everyone
conf "ntp = on"
r=$(/bin/oos-firewall --print)
[ "$r" = "$(cat /w/rules-empty)" ] || fail "no net.allow: $r"
conf "net.allow ="
[ "$(/bin/oos-firewall --print)" = "$r" ] || fail "an empty net.allow"
# everyone, when asked for
conf "net.allow = 0.0.0.0/0,::/0"
r=$(/bin/oos-firewall --print 2> /c/all.log)
echo "$r" | grep -q 'ip saddr { 0.0.0.0/0 } accept' || fail "0.0.0.0/0: $r"
echo "$r" | grep -q 'ip6 saddr { ::/0 } accept' || fail "::/0: $r"
[ -s /c/all.log ] && fail "0.0.0.0/0,::/0 left out: $(cat /c/all.log)"

echo "== loaded"
member4() { nft get element inet oos_fw onlink4 "{ $1 }" >/dev/null 2>&1; }
conf "ntp = on"
/bin/oos-firewall 2> /c/lan.log || fail "apply without a list: $(cat /c/lan.log)"
for a in 192.168.1.9 10.9.9.1 10.20.0.9 172.16.0.9 169.254.9.9; do member4 $a || fail "$a not in onlink4"; done
for a in 1.2.3.4 8.8.8.8 172.1.1.1 198.51.100.5 203.0.113.7 127.0.0.1 192.168.235.2; do
	member4 $a && fail "$a in onlink4"
done
grep -q 'inbound only from this network: 169.254.0.0/16, fe80::/10, the IPv4 prefixes on the link' /c/lan.log ||
	fail "log without a list: $(cat /c/lan.log)"
conf "net.allow = 0.0.0.0/0,::/0"
/bin/oos-firewall 2> /c/all.log || fail "apply 0.0.0.0/0,::/0: $(cat /c/all.log)"
t=$(nft list chain inet oos_fw input)
echo "$t" | grep -q 'ip saddr 0.0.0.0/0 accept' && echo "$t" | grep -q 'ip6 saddr ::/0 accept' || fail "everyone: $t"
conf "net.allow = 192.0.2.0/24 fe80::/10 onlink6"
/bin/oos-firewall || fail "apply"
member() { nft get element inet oos_fw onlink6 "{ $1 }" >/dev/null 2>&1; }
member 2001:db8:5:7::abcd || fail "on-link address not in the set"
member fd12:3456:0:9::1 || fail "ULA /48 not in the set"
member 2001:db8:99::1 && fail "routed prefix in the set"
member 2a00:1450:4001::1 && fail "internet address in the set"
[ "$(cat /tmp/oos-net6.prefixes)" = "$want" ] || fail "prefix file: $(cat /tmp/oos-net6.prefixes)"

echo "== watch"
OOS_FW6_PERIOD=1 /bin/oos-firewall watch 2> /c/watch.log &
wp=$!
sed -i 's/^2001:db8:5:7::/2001:db8:6:1::/' /c/routes
n=0; until grep -q '2001:db8:6:1::/64' /tmp/oos-net6.prefixes 2>/dev/null || [ $n -ge 10 ]; do sleep 1; n=$((n + 1)); done
member 2001:db8:6:1::5 || fail "new prefix not in the set"
member 2001:db8:5:7::abcd && fail "old prefix still in the set"
grep -v -e '^fd12' -e '^2001:DB8:77' /w/routes | grep -v '^2001:db8:5:7' > /c/routes
sed -i '/^2001:db8:6:1::/d' /c/routes
sed -i '/ dev /!d' /c/routes
n=0; until [ -z "$(cat /tmp/oos-net6.prefixes)" ] || [ $n -ge 10 ]; do sleep 1; n=$((n + 1)); done
[ -z "$(cat /tmp/oos-net6.prefixes)" ] || fail "prefixes gone: $(cat /tmp/oos-net6.prefixes)"
member 2001:db8:6:1::5 && fail "set not emptied"
kill $wp
grep -q 'IPv6 prefixes on the link: 2001:db8:6:1::/64' /c/watch.log || fail "watch log: $(cat /c/watch.log)"
conf "net.allow = 192.0.2.0/24"
timeout 3 /bin/oos-firewall watch || fail "watch without onlink6 does not end"
# no list: the watcher follows the IPv4 prefixes on the link too
cp /w/routes /c/routes
conf "ntp = on"
/bin/oos-firewall 2> /dev/null || fail "apply without a list"
OOS_FW6_PERIOD=1 /bin/oos-firewall watch 2> /c/watch4.log &
wp=$!
sed -i 's/^192.168.1.0/192.168.50.0/' /c/routes4
echo "2001:db8:abc::/64 dev eth0  metric 256" >> /c/routes
n=0; until member4 192.168.50.1 && member 2001:db8:abc::1 || [ $n -ge 10 ]; do sleep 1; n=$((n + 1)); done
member4 192.168.50.1 || fail "watch: new IPv4 prefix not in the set"
member4 192.168.1.9 && fail "watch: old IPv4 prefix still in the set"
member4 10.20.0.9 || fail "watch: an IPv4 prefix that stayed is gone"
member 2001:db8:abc::1 || fail "watch without a list: new IPv6 prefix not in the set"
kill $wp
grep -q 'IPv4 prefixes on the link: 10.0.0.0/8, 10.20.0.0/16, 169.254.0.0/16, 172.16.0.0/12, 192.168.50.0/24' \
	/c/watch4.log || fail "watch log without a list: $(cat /c/watch4.log)"
cp /w/routes /c/routes
cp /w/routes4 /c/routes4

echo "== a typo in net.allow"
# each of these made nft refuse the whole ruleset, which left the scope without a firewall
conf "net.allow = 192.0.2.0/ 198.51.100.0/24 2001:db8:::1 2001:db8::1::2 1:2:3:4:5:6:7:8:9 2001:db8::/64 ::1"
r=$(/bin/oos-firewall --print 2> /c/typo.log)
echo "$r" | grep -q 'ip saddr { 198.51.100.0/24 } accept' || fail "typo: IPv4 kept: $r"
echo "$r" | grep -q 'ip6 saddr { 2001:db8::/64, ::1 } accept' || fail "typo: IPv6 kept: $r"
grep -q 'left out: 192.0.2.0/ 2001:db8:::1 2001:db8::1::2 1:2:3:4:5:6:7:8:9' /c/typo.log || fail "typo log: $(cat /c/typo.log)"
/bin/oos-firewall 2> /dev/null || fail "typo: apply"

echo "== nft refuses the ruleset: closed, not open"
mv /bin/nft /bin/nft.real
# it refuses every ruleset that lets a prefix of net.allow in; the computer on the USB cable (oos-gadget's prefix)
# stays in the closed one, as loopback does
printf '#!/bin/sh\ngrep -v "iifname \\"usb" "$2" | grep -q saddr && exit 1\nexec /bin/nft.real "$@"\n' > /bin/nft
chmod +x /bin/nft
# a list, and none (this network only)
for c in "net.allow = 192.0.2.0/24" "ntp = on"; do
	conf "$c"
	/bin/oos-firewall 2> /c/refused.log && fail "$c: a refused ruleset reported as applied"
	t=$(nft.real list table inet oos_fw)
	echo "$t" | grep -q 'policy drop' || fail "$c: closed: no drop policy: $t"
	echo "$t" | grep -v 'iifname "usb' | grep -q 'saddr' && fail "$c: closed: a prefix is let in: $t"
	grep -q 'inbound closed except loopback' /c/refused.log || fail "$c: closed log: $(cat /c/refused.log)"
done
mv /bin/nft.real /bin/nft

echo "== reload: net.allow changed while the scope runs (Remote services > Allowed)"
alive() { s=$(awk '{ print $3 }' /proc/"$1"/stat 2>/dev/null); [ -n "$s" ] && [ "$s" != Z ]; }
watcher() { p=$(cat /tmp/oos-firewall-watch.pid 2>/dev/null) && [ -n "$p" ] && alive "$p" && echo "$p"; }
conf "net.allow = 192.0.2.0/24 onlink6"
OOS_FW6_PERIOD=1 /bin/oos-firewall reload 2> /c/reload.log || fail "reload: $(cat /c/reload.log)"
t=$(nft list table inet oos_fw)
echo "$t" | grep -q 'ip saddr 192.0.2.0/24 accept' || fail "reload: the new list: $t"
echo "$t" | grep -q 'ip6 saddr @onlink6 accept' || fail "reload: onlink6: $t"
w1=; n=0; until w1=$(watcher) || [ $n -ge 10 ]; do sleep 1; n=$((n + 1)); done
[ -n "$w1" ] || fail "reload: no watcher with onlink6"
echo "2001:db8:abc::/64 dev eth0  metric 256" >> /c/routes
n=0; until member 2001:db8:abc::1 || [ $n -ge 10 ]; do sleep 1; n=$((n + 1)); done
member 2001:db8:abc::1 || fail "reload: the watcher does not follow the prefixes"
conf "net.allow = 198.51.100.0/24"
/bin/oos-firewall reload 2>> /c/reload.log || fail "reload without onlink6: $(cat /c/reload.log)"
t=$(nft list table inet oos_fw)
echo "$t" | grep -q 'ip saddr 198.51.100.0/24 accept' || fail "reload: the second list: $t"
echo "$t" | grep -q -e 192.0.2.0 -e onlink6 && fail "reload: the old list kept: $t"
n=0; while alive "$w1" && [ $n -lt 10 ]; do sleep 1; n=$((n + 1)); done
alive "$w1" && fail "reload: the watcher of the old list still runs"
[ -n "$(watcher)" ] && fail "reload: a watcher without onlink6"
[ -e /tmp/oos-net6.prefixes ] && fail "reload: the prefix file kept without onlink6"

echo "== reload: net.allow removed: this network only, as a start without it"
conf "net.allow = 192.0.2.0/24 onlink6"
OOS_FW6_PERIOD=1 /bin/oos-firewall reload 2>> /c/reload.log || fail "reload: $(cat /c/reload.log)"
w1=; n=0; until w1=$(watcher) || [ $n -ge 10 ]; do sleep 1; n=$((n + 1)); done
conf "ntp = on"
OOS_FW6_PERIOD=1 /bin/oos-firewall reload 2>> /c/reload.log || fail "reload without net.allow: $(cat /c/reload.log)"
t=$(nft list table inet oos_fw)
echo "$t" | grep -q 'ip saddr @onlink4 accept' || fail "reload without net.allow: no onlink4: $t"
echo "$t" | grep -q 'ip6 saddr @onlink6 accept' || fail "reload without net.allow: no onlink6: $t"
echo "$t" | grep -q 192.0.2.0 && fail "reload without net.allow: the old list kept: $t"
member4 192.168.1.9 || fail "reload without net.allow: the network is not let in"
member4 8.8.8.8 && fail "reload without net.allow: the internet is let in"
n=0; while [ -n "$w1" ] && alive "$w1" && [ $n -lt 10 ]; do sleep 1; n=$((n + 1)); done
[ -n "$w1" ] && alive "$w1" && fail "reload without net.allow: the watcher of the old list still runs"
w2=; n=0; until w2=$(watcher) || [ $n -ge 10 ]; do sleep 1; n=$((n + 1)); done
[ -n "$w2" ] || fail "reload without net.allow: no watcher"
[ -s /tmp/oos-net6.prefixes ] || fail "reload without net.allow: no prefix file"
sed -i 's/^192.168.1.0/192.168.78.0/' /c/routes4
n=0; until member4 192.168.78.1 || [ $n -ge 10 ]; do sleep 1; n=$((n + 1)); done
member4 192.168.78.1 || fail "reload without net.allow: the watcher does not follow the IPv4 prefixes"
cp /w/routes4 /c/routes4
# an empty line in the settings is no list either (it switches an image default off)
conf "net.allow = 192.0.2.0/24"
/bin/oos-firewall reload 2>> /c/reload.log || fail "reload: $(cat /c/reload.log)"
conf "net.allow ="
/bin/oos-firewall reload 2>> /c/reload.log || fail "reload with an empty line: $(cat /c/reload.log)"
t=$(nft list table inet oos_fw)
echo "$t" | grep -q 'ip saddr @onlink4 accept' || fail "reload with an empty line: no onlink4: $t"
echo "$t" | grep -q 192.0.2.0 && fail "reload with an empty line: the old list kept: $t"

echo "== DHCP lease: time zone, IPv6 kept"
ip link add d0 type dummy && ip link set d0 up
n=0; until ip -6 addr show dev d0 | grep -q 'inet6 fe80'; do sleep 1; n=$((n + 1)); [ $n -ge 5 ] && break; done
ip -6 addr add 2001:db8:5:7::9/64 dev d0
cp /etc/resolv.conf /c/resolv
printf 'nameserver 192.0.2.99\nnameserver 2001:db8::53\nnameserver fe80::1%%d0\n' > /etc/resolv.conf
interface=d0 ip=10.9.9.9 mask=24 tzstr='CET-1CEST,M3.5.0,M10.5.0/3' ntpsrv=10.9.9.1 dns=192.0.2.53 \
	sh /etc/udhcpc.script bound
[ "$(cat /etc/resolv.conf)" = "$(printf 'nameserver 192.0.2.53\nnameserver 2001:db8::53\nnameserver fe80::1%%d0')" ] ||
	fail "resolv.conf: the lease's servers first, the IPv6 ones kept: $(cat /etc/resolv.conf)"
[ "$(cat /tmp/oos-dhcp-tz.d0)" = 'CET-1CEST,M3.5.0,M10.5.0/3' ] || fail "tz file"
[ "$(cat /tmp/oos-dhcp-ntp.d0)" = 10.9.9.1 ] || fail "ntp file"
ip -4 addr show dev d0 | grep -q 'inet 10.9.9.9/24' || fail "IPv4 address"
ip -6 addr show dev d0 | grep -q 'inet6 fe80' || fail "link-local address flushed"
ip -6 addr show dev d0 | grep -q 'inet6 2001:db8:5:7::9' || fail "SLAAC address flushed"
# a renewal with another address and server writes the file again: the IPv6 lines stay, the old IPv4 one goes
interface=d0 ip=10.9.9.8 mask=24 dns=192.0.2.54 sh /etc/udhcpc.script renew
[ "$(cat /etc/resolv.conf)" = "$(printf 'nameserver 192.0.2.54\nnameserver 2001:db8::53\nnameserver fe80::1%%d0')" ] ||
	fail "resolv.conf after a renewal: $(cat /etc/resolv.conf)"
# a hostile string is stored as it came (oos-ui parses it) and runs nothing
interface=d0 ip=10.9.9.8 mask=24 tzstr='$(touch /c/pwned);`touch /c/pwned`' sh /etc/udhcpc.script bound
[ -e /c/pwned ] && fail "the lease ran a command"
interface=d0 ip=10.9.9.8 mask=24 sh /etc/udhcpc.script renew
[ -e /tmp/oos-dhcp-tz.d0 ] && fail "tz file kept without option 100"
interface=d0 sh /etc/udhcpc.script deconfig
cp /c/resolv /etc/resolv.conf

echo "== IPv6 secret"
# a new secret is logged as made only after `sync` (ext2 without a journal: it must reach the card at once); the
# image's busybox runs its applets before PATH, so the call itself cannot be counted here
s1=$(/bin/oos-net6 --secret /c/net/ipv6.secret 2> /c/net6.log)
grep -q 'secret made' /c/net6.log || fail "no 'made' log: $(cat /c/net6.log)"
s2=$(/bin/oos-net6 --secret /c/net/ipv6.secret 2> /c/net6.log)
grep -q 'secret kept' /c/net6.log || fail "no 'kept' log: $(cat /c/net6.log)"
echo "$s1" | grep -Eqx '([0-9a-f]{4}:){7}[0-9a-f]{4}' || fail "secret format: $s1"
[ "$s1" = "$s2" ] || fail "secret not kept"
[ "$(stat -c %a /c/net/ipv6.secret)" = 600 ] || fail "secret mode $(stat -c %a /c/net/ipv6.secret)"
# what an unsynced reboot left: an empty file. A new secret is made (and synced), never an empty one used
: > /c/net/ipv6.secret
s3=$(/bin/oos-net6 --secret /c/net/ipv6.secret 2> /dev/null)
echo "$s3" | grep -Eqx '([0-9a-f]{4}:){7}[0-9a-f]{4}' && [ "$(cat /c/net/ipv6.secret)" = "$s3" ] || fail "empty file: $s3"
# /oos: written only while it is mounted writable; read only (oos-data-close), a secret is used but not written
echo "/dev/mmcblk0p1 /oos ext2 ro,relatime 0 0" > /c/mounts
s4=$(OOS_MOUNTS=/c/mounts /bin/oos-net6 --secret /oos/net/ipv6.secret 2> /c/net6.log)
echo "$s4" | grep -Eqx '([0-9a-f]{4}:){7}[0-9a-f]{4}' || fail "read only: no secret for this start"
[ -e /oos/net/ipv6.secret ] && fail "read only: the secret written"
grep -q 'read only' /c/net6.log || fail "read only: not logged: $(cat /c/net6.log)"
echo "/dev/mmcblk0p1 /oos ext2 rw,relatime 0 0" > /c/mounts
s5=$(OOS_MOUNTS=/c/mounts /bin/oos-net6 --secret /oos/net/ipv6.secret 2> /c/net6.log)
[ "$(cat /oos/net/ipv6.secret 2>/dev/null)" = "$s5" ] || fail "writable: secret not written: $(cat /c/net6.log)"
[ "$(stat -c %a /oos/net)" = 700 ] || fail "secret folder mode $(stat -c %a /oos/net)"
[ "$(OOS_MOUNTS=/c/mounts /bin/oos-net6 --secret /oos/net/ipv6.secret 2> /dev/null)" = "$s5" ] || fail "secret not kept"

echo "== MAC address: oos-mac and its callers leave /oos alone"
# rcS asks oos-mac once at every start, oos-gadget (usb.net = on) at every start and every apply; none of them writes
# a setting, so a user's eth.mac stays and a copied card gets the address of its own CID
echo 0123456789abcdef0123456789abcdef > /c/cid
export OOS_CID_FILE=/c/cid OOS_MOUNTS=/c/mounts
echo "/dev/mmcblk0p1 /oos ext2 rw 0 0" > /c/mounts
cid="$(echo 0123456789abcdef0123456789abcdef | md5sum | cut -c1-10 | sed 's/../&:/g; s/:$//')"
conf "usb.net = on" "eth.mac = 02:11:22:33:44:01"
cp /oos/system.conf /c/conf.before
export OOS_CONFIGFS=/c/cfs OOS_UDC_DIR=/c/udc OOS_GADGET_RUN=/c/grun OOS_GADGET_STATE=/c/gstate OOS_GADGET_NET=/c/gnet
mkdir -p /c/cfs/usb_gadget /c/udc/fake.udc
for n in 1 2 3; do
	[ "$(/bin/oos-mac 2>/dev/null)" = 02:11:22:33:44:01 ] || fail "rcS: the user's eth.mac, start $n"
	# a directory tree stands in for configfs: the gadget gets as far as its first function (the scope's and the
	# computer's address and the serial number, from oos-mac), then misses what configfs would make by itself
	/bin/oos-gadget apply > /dev/null 2>&1
	rm -f /c/cfs/usb_gadget/oos/UDC
done
[ "$(cat /c/cfs/usb_gadget/oos/functions/rndis.usb0/dev_addr 2>/dev/null)" = "06:$cid" ] ||
	fail "oos-gadget: the scope's RNDIS address from the CID, not from eth.mac: $(cat /c/cfs/usb_gadget/oos/functions/rndis.usb0/dev_addr)"
[ "$(cat /c/cfs/usb_gadget/oos/strings/0x409/serialnumber 2>/dev/null)" = "02$(echo "$cid" | tr -d :)" ] ||
	fail "oos-gadget: the serial number from the CID"
cmp -s /c/conf.before /oos/system.conf || fail "system.conf changed: $(cat /oos/system.conf)"
conf "usb.net = on"
[ "$(/bin/oos-mac 2>/dev/null)" = "02:$cid" ] || fail "no eth.mac: the address of the CID"
echo fedcba9876543210fedcba9876543210 > /c/cid
[ "$(/bin/oos-mac 2>/dev/null)" != "02:$cid" ] || fail "a copied card: the address of its own CID"
cmp -s /oos/system.conf /dev/stdin <<C || fail "system.conf written without eth.mac: $(cat /oos/system.conf)"
usb.net = on
C
unset OOS_CID_FILE OOS_MOUNTS OOS_CONFIGFS OOS_UDC_DIR OOS_GADGET_RUN OOS_GADGET_STATE OOS_GADGET_NET
: > /oos/system.conf

echo "== without a USB prefix"
# oos-gadget missing or failing: the USB line stays out, the rest of the ruleset loads (an empty prefix made nft
# refuse it all, and the scope ran without a firewall)
mv /bin/oos-gadget /bin/oos-gadget.off
conf "net.allow = 192.0.2.0/24"
r=$(/bin/oos-firewall --print 2> /dev/null)
echo "$r" | grep -q 'iifname "usb\*" ip saddr' && fail "a USB line without a prefix"
echo "$r" | grep -q 'ip saddr { 192.0.2.0/24 } accept' || fail "the ruleset without a USB prefix"
/bin/oos-firewall 2> /c/nogadget.log || fail "apply without a USB prefix: $(cat /c/nogadget.log)"
grep -q 'NO firewall' /c/nogadget.log && fail "no firewall without a USB prefix"
nft list chain inet oos_fw input | grep -q '192.0.2.0/24' || fail "the loaded ruleset without a USB prefix"
mv /bin/oos-gadget.off /bin/oos-gadget

[ $ok = 1 ] && echo "fw-sim: all passed" || { echo "fw-sim: FAILED"; exit 1; }
TEST

# net.ipv6 on and off on the kernel's interfaces: a container without a network of its own, with dummy interfaces as
# eth0 and the others, as on the scope when rcS runs (eth0 there and down, lo up)
cat > "$w/test6" <<'TEST'
set -u
ok=1
fail() { echo "FAIL: $*"; ok=0; }
P=/proc/sys/net/ipv6/conf
dis() { cat $P/$1/disable_ipv6; }
has6() { ip -6 addr show dev "$1" | grep -q inet6; }
# the kernel makes the link-local address when the link comes up, a moment later
link_local() {
	n=0
	until ip -6 addr show dev "$1" | grep -q 'inet6 fe80' || [ $n -ge 5 ]; do sleep 1; n=$((n + 1)); done
	ip -6 addr show dev "$1" | grep -q 'inet6 fe80'
}
ip link set lo up

echo "== net.ipv6 = on: IPv6 stays on"
ip link add eth0 type dummy
/bin/oos-net6 2> /c/net6.log || fail "on: $(cat /c/net6.log)"
grep -q 'not taken' /c/net6.log && fail "on: a sysctl refused: $(cat /c/net6.log)"
ip link set eth0 up
ip link add d1 type dummy && ip link set d1 up
for c in default eth0 d1 lo; do [ "$(dis $c)" = 0 ] || fail "on: disable_ipv6 on $c"; done
[ "$(cat $P/d1/addr_gen_mode)" = 2 ] || fail "on: a later interface without stable-privacy addresses"
link_local eth0 || fail "on: no link-local address on eth0"
link_local d1 || fail "on: no link-local address on d1"
# what SLAAC gives on a LAN, for the off below to take away
ip -6 addr add 2001:db8:5:7::9/64 dev d1

echo "== net.ipv6 = off: IPv6 on lo only, on the interfaces there and on those that come later"
ip link add d2 type dummy
/bin/oos-net6 off 2> /c/net6.log || fail "off: $(cat /c/net6.log)"
grep -q 'off: IPv6 on lo only' /c/net6.log || fail "off: no log: $(cat /c/net6.log)"
grep -q 'not taken' /c/net6.log && fail "off: a sysctl refused: $(cat /c/net6.log)"
ip link set d2 up
ip link add d3 type dummy && ip link set d3 up
for c in default eth0 d1 d2 d3; do [ "$(dis $c)" = 1 ] || fail "off: disable_ipv6 on $c = $(dis $c)"; done
# `all` would have switched lo off as well
[ "$(dis lo)" = 0 ] || fail "off: IPv6 off on lo"
[ "$(dis all)" = 0 ] || fail "off: all written"
sleep 2
for d in eth0 d1 d2 d3; do has6 $d && fail "off: an IPv6 address on $d: $(ip -6 addr show dev $d)"; done
ip -6 addr show dev lo | grep -q 'inet6 ::1/128' || fail "off: ::1 gone"

[ $ok = 1 ] && echo "fw-sim: IPv6 on and off passed" || { echo "fw-sim: IPv6 on and off FAILED"; exit 1; }
TEST

docker run --rm --platform linux/arm64 --cap-add NET_ADMIN --sysctl net.ipv6.conf.all.disable_ipv6=0 \
	--sysctl net.ipv6.conf.default.disable_ipv6=0 \
	-v "$w:/w:ro" -v "$root/rootfs/initramfs:/src:ro" -v "$out:/out:ro" "$OOS_ALPINE" sh -euc '
	cp /w/busybox /bin/busybox
	for a in sh ip awk sed grep sort cat od tr mv mkdir chmod dirname sleep timeout stat cp sync setsid md5sum cut rm; do
		ln -sf busybox /bin/$a
	done
	for f in oos-conf oos-firewall oos-net6 oos-gadget oos-mac; do cp /src/bin/$f /bin/; done
	cp /src/etc/udhcpc.script /etc/udhcpc.script
	cp /out/nft /bin/
	mkdir -p /c
	sh /w/test
'

# the sysctls of the container's own network namespace are written here, so /proc/sys is not mounted read-only, and
# AppArmor's docker-default profile is off: it denies writes below /proc/sys but kernel/ on hosts that have AppArmor
# (the Ubuntu runners of CI; Docker Desktop has none), and oos-net6 would only log that each sysctl was not taken
docker run --rm --platform linux/arm64 --network none --cap-add NET_ADMIN --security-opt systempaths=unconfined \
	--security-opt apparmor=unconfined \
	--sysctl net.ipv6.conf.all.disable_ipv6=0 --sysctl net.ipv6.conf.default.disable_ipv6=0 \
	-v "$w:/w:ro" -v "$root/rootfs/initramfs:/src:ro" "$OOS_ALPINE" sh -euc '
	cp /w/busybox /bin/busybox
	for a in sh ip sed grep cat od tr mv mkdir chmod dirname sleep sync; do ln -sf busybox /bin/$a; done
	cp /src/bin/oos-net6 /bin/
	mkdir -p /c
	sh /w/test6
'
