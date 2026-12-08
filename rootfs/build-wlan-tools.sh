#!/bin/sh
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
# build-wlan-tools.sh - static wpa_supplicant and wpa_cli for the image (docs/wlan.md), in Docker, into
# rootfs/out/. boot/build-dev-image.sh runs it when they are missing or out of date (deps.sh). Only what WPA/WPA2/WPA3
# personal needs: nl80211, the control socket, SAE. No EAP, no P2P.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out="$here/out"
. "$here/../tools/lib/portable.sh"
. "$here/deps.sh"
. "$here/../tools/lib/docker.sh"
ver=$(dep_ver wpa_supplicant)
dep_fetch wpa_supplicant "$out" >/dev/null
# libnl comes from Alpine's libnl3-static and is linked in (LGPL-2.1-or-later): its source goes with a release
# (THIRD-PARTY-LICENSES.md). Alpine builds the package from these two files; the build stops below when the package
# Alpine installs is another version than the one fetched here (then rootfs/deps.lock follows).
libnl=$(dep_ver libnl)
dep_fetch libnl "$out" >/dev/null
dep_fetch libnl-musl-patch "$out" >/dev/null
# SAE (WPA3) needs elliptic curves, which wpa_supplicant's internal crypto lacks: OpenSSL's libcrypto, built here from
# its deps.lock line (Apache-2.0, THIRD-PARTY-LICENSES.md), static and without the algorithms and the TLS that
# wpa_supplicant does not use. DES and MD4 stay: crypto_openssl.c refers to them.
openssl=$(dep_ver openssl)
dep_fetch openssl "$out" >/dev/null
# arm64 containers: on an x86-64 host through QEMU (boot/build-dev-image.sh says how); the results belong to the caller
docker run --rm --platform linux/arm64 -e OUT_OWNER="$(id -u):$(id -g)" -e VER="$ver" -e LIBNL="$libnl" -e OPENSSL="$openssl" -v "$out:/out" -v "$here/wpa-config-roundtrip.c:/roundtrip.c:ro" "$OOS_ALPINE" sh -euc '
	apk add --no-cache build-base linux-headers pkgconf perl libnl3-dev libnl3-static >/dev/null
	apk list -I libnl3-static 2>/dev/null | grep -q "^libnl3-static-$LIBNL-r" || { echo "libnl3-static of this Alpine is not $LIBNL (rootfs/deps.lock): $(apk list -I libnl3-static 2>/dev/null)" >&2; exit 1; }
	cd /tmp && tar -xzf /out/openssl-$OPENSSL.tar.gz && cd openssl-$OPENSSL
	./Configure linux-aarch64 --prefix=/tmp/ssl --libdir=lib no-shared no-module no-dso no-engine no-legacy no-apps \
		no-docs no-tests no-ssl no-tls no-dtls no-quic no-sock no-http no-ocsp no-cms no-ts no-srp no-psk no-comp \
		no-ct no-async no-autoload-config no-uplink no-ui-console no-deprecated no-filenames no-err no-padlockeng \
		no-afalgeng no-capieng no-aria no-bf no-blake2 no-camellia no-cast no-chacha no-idea no-mdc2 no-ocb \
		no-poly1305 no-rc2 no-rc4 no-rc5 no-rmd160 no-scrypt no-seed no-siphash no-sm2 no-sm2-precomp no-sm3 no-sm4 \
		no-whirlpool no-ml-dsa no-ml-kem no-slh-dsa no-argon2 no-ecx no-dsa no-gost no-siv no-cmp no-ssl-trace \
		no-srtp no-nextprotoneg no-rfc3779 no-ec2m -Os -ffunction-sections -fdata-sections >/tmp/openssl.log 2>&1 &&
		make -j"$(nproc)" build_libs >>/tmp/openssl.log 2>&1 && make install_dev >>/tmp/openssl.log 2>&1 ||
		{ tail -30 /tmp/openssl.log; exit 1; }
	cd /tmp && tar -xzf /out/wpa_supplicant-$VER.tar.gz && cd wpa_supplicant-$VER/wpa_supplicant
	# SAVE_CONFIG writes a printable value in quotes. On reading, the line ends at a # outside a pair of quotes, so a
	# password or name with a " and a # after it read back short, or the whole file was refused. Such a value is
	# written in hex, which the reader takes for every string field; wpa-config-roundtrip.c checks that below.
	patch -p0 <<PATCH
--- config.c
+++ config.c
@@ -173 +173 @@
-	if (is_hex(value, len))
+	if (is_hex(value, len) || memchr(value, 0x22, len))
PATCH
	cat > .config <<CFG
CONFIG_DRIVER_NL80211=y
CONFIG_LIBNL32=y
CONFIG_CTRL_IFACE=y
CONFIG_BACKEND=file
CONFIG_TLS=openssl
CONFIG_SAE=y
CONFIG_NO_RANDOM_POOL=y
CONFIG_GETRANDOM=y
CONFIG_IEEE80211W=y
CONFIG_NO_CONFIG_BLOBS=y
CONFIG_DEBUG_FILE=y
CFG
	export LDFLAGS="-static -Wl,--gc-sections -L/tmp/ssl/lib" CFLAGS="-Os -ffunction-sections -fdata-sections -I/tmp/ssl/include"
	make -j"$(nproc)" wpa_supplicant wpa_cli >/tmp/build.log 2>&1 || { tail -30 /tmp/build.log; exit 1; }
	sed -n "/^static char \* wpa_config_write_string_ascii/,/^static char \* wpa_config_write_str(/p" config.c | sed "\$d" \
		> /tmp/write_string.inc
	cc -I/tmp -I../src -I../src/utils -o /tmp/roundtrip /roundtrip.c ../src/utils/common.c ../src/utils/config.c \
		../src/utils/os_unix.c ../src/utils/wpa_debug.c && /tmp/roundtrip || { echo "wpa_supplicant.conf round trip failed" >&2; exit 1; }
	strip wpa_supplicant wpa_cli
	# a message of its SAE code (sme.c) is in the binary only when SAE was built in
	grep -aq "SAE: Cannot use H2E" wpa_supplicant || { echo "wpa_supplicant built without SAE" >&2; exit 1; }
	cp wpa_supplicant wpa_cli /out/
	# the licence text itself stands in the README, up to the end of its disclaimer
	sed "/SUCH DAMAGE/q" ../README > /out/wpa_supplicant.COPYING
	chown "$OUT_OWNER" /out/*
'
dep_stamp "$out/wpa_supplicant" "$here/build-wlan-tools.sh" "$here/wpa-config-roundtrip.c" wpa_supplicant libnl \
	libnl-musl-patch openssl
ls -la "$out/wpa_supplicant" "$out/wpa_cli"
