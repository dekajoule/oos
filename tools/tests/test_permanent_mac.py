# Copyright (C) 2026 OOS contributors
# SPDX-License-Identifier: GPL-2.0-or-later
"""The MAC address of eth0 is its permanent one (docs/network.md 8): the probe parameter of kernel patch 0014, compiled
on the host around the patch's own helper, and `oos-board ethernet`, which loads the driver with it and checks the
address eth0 got. No network, no kernel build; needs sh and a C compiler. Example addresses only."""
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PATCH = ROOT / "kernel/patches/0014-net-stmmac-rockchip-permanent-mac-at-probe.patch"
MAC = "02:11:22:33:44:04"
BEFORE = "02:11:22:33:44:99"

# the kernel's helpers the patch calls, as they behave (lib/hexdump.c, include/linux/etherdevice.h)
HARNESS = r"""
#include <errno.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#define ETH_ALEN 6
typedef unsigned char u8;
struct stmmac_resources { u8 mac[ETH_ALEN]; };
struct device { int unused; };
struct platform_device { struct device dev; };
#define dev_warn(dev, ...) ((void)(dev), fprintf(stderr, __VA_ARGS__))
static bool mac_pton(const char *s, u8 *mac) {
    unsigned int b[ETH_ALEN];
    int n = 0;
    if (strlen(s) < 17 || sscanf(s, "%2x:%2x:%2x:%2x:%2x:%2x%n", &b[0], &b[1], &b[2], &b[3], &b[4], &b[5], &n) != 6
        || n != 17)
        return false;
    for (int i = 0; i < ETH_ALEN; i++) mac[i] = b[i];
    return true;
}
static bool is_valid_ether_addr(const u8 *a) {
    static const u8 zero[ETH_ALEN];
    return !(a[0] & 1) && memcmp(a, zero, ETH_ALEN);
}
#define module_param(name, type, perm)
#define MODULE_PARM_DESC(name, text)
HELPER
int main(int argc, char **argv) {
    struct stmmac_resources res;
    mac_pton(argv[1], res.mac);
    macaddr = argc > 2 ? argv[2] : NULL;
    struct platform_device pdev;
    rk_gmac_set_mac(&pdev, &res);
    int rc = 0;
    for (int i = 0; i < ETH_ALEN; i++) printf("%02x%s", res.mac[i], i < ETH_ALEN - 1 ? ":" : "");
    return rc == 0 ? 0 : rc == -EINVAL ? 3 : 4;
}
"""


def added(patch):
    return "\n".join(l[1:] for l in patch.splitlines() if l.startswith("+") and not l.startswith("+++"))


class RcsFallback(unittest.TestCase):
    """rcS's MAC step with stand-ins for oos-mac, oos-board, ip and the kernel log."""

    def run_step(self, board_rc, mac=MAC):
        rcs = (ROOT / "rootfs/initramfs/etc/rcS").read_text()
        start = rcs.index("mac=$(/bin/oos-mac")
        step = rcs[start : rcs.index("\nfi\n", start) + 4]
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            # one pass: a temporary directory under /tmp (Linux) must not be rewritten again
            paths = {"/bin/": f"{d}/", "/tmp/": f"{d}/", "/dev/kmsg": f"{d}/kmsg"}
            step = re.sub("|".join(map(re.escape, paths)), lambda m: paths[m.group(0)], step)
            stubs = (
                ("oos-mac", f"echo {mac}"),
                ("oos-board", f'echo "$*" >> {d}/board.calls; exit {board_rc}'),
                ("ip", f'echo "$*" >> {d}/ip.calls'),
            )
            for name, body in stubs:
                (d / name).write_text(f"#!/bin/sh\n{body}\n")
                (d / name).chmod(0o755)
            env = dict(os.environ, PATH=f"{d}{os.pathsep}{os.environ['PATH']}")
            subprocess.run(["sh", "-c", step], env=env)
            read = lambda f: (d / f).read_text() if (d / f).exists() else ""
            return read("board.calls"), read("ip.calls"), read("kmsg")

    # Break it catches: a failed probe (a board without the command, a kernel with the driver built in) leaving eth0
    # with a random address at every start, and the address set twice when the probe took it.
    def test_the_address_is_set_with_ip_link_only_when_the_probe_did_not_take_it(self):
        self.assertEqual(self.run_step(0), (f"ethernet {MAC}\n", "", ""))
        for rc in (1, 2):
            board, ip, kmsg = self.run_step(rc)
            self.assertEqual((board, ip), (f"ethernet {MAC}\n", f"link set eth0 address {MAC}\n"), rc)
            self.assertIn("did not take its MAC address", kmsg)
        self.assertEqual(self.run_step(1, mac="")[1], "", "no address from oos-mac: nothing to set")


class ProbeParameter(unittest.TestCase):
    @unittest.skipUnless(shutil.which("cc"), "no C compiler")
    def test_a_valid_address_replaces_the_one_of_the_device_tree_and_others_are_ignored(self):
        code = added(PATCH.read_text())
        helper = code[code.index("static char *macaddr;"):]
        helper = helper[: helper.index("\n}\n") + 3]
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / "probe.c").write_text(HARNESS.replace("HELPER", helper))
            subprocess.run(["cc", "-Wall", "-Wextra", "-Werror", "-o", "probe", "probe.c"], cwd=d, check=True)

            def probe(*arg):
                r = subprocess.run([str(Path(d) / "probe"), BEFORE, *arg], capture_output=True, text=True)
                return r.returncode, r.stdout

            self.assertEqual(probe(), (0, BEFORE), "without the parameter the address stays")
            self.assertEqual(probe(MAC), (0, MAC))
            self.assertEqual(probe(MAC.upper()), (0, MAC))
            for bad in ("", "nope", "00:00:00:00:00:00", "03" + MAC[2:], MAC + ":00", MAC[:-1]):
                self.assertEqual(probe(bad), (0, BEFORE), bad)

    def test_the_driver_is_a_module_the_image_holds_and_the_probe_uses_the_parameter_first(self):
        self.assertIn("CONFIG_DWMAC_ROCKCHIP=m\n", (ROOT / "kernel/config").read_text())
        self.assertIn(PATCH.name, (ROOT / "kernel/series").read_text().split())
        board = (ROOT / "rootfs/board/dho/etc/oos-board").read_text()
        self.assertIn("dwmac-rockchip", re.search(r'^OOS_MODULE_NAMES="([^"]*)"', board, re.M).group(1).split())
        patch = PATCH.read_text()
        # before the glue's set-up and stmmac_dvr_probe, which registers the device with the address
        self.assertLess(patch.index("+\trk_gmac_set_mac(pdev, &stmmac_res);"), patch.index(" \t/* If the stmmac"))


class BoardEthernet(unittest.TestCase):
    """`oos-board ethernet [MAC]` with a stand-in for modprobe and for eth0's address in sysfs."""

    def run_board(self, d, *args):
        script = (ROOT / "rootfs/board/dho/bin/oos-board").read_text()
        (d / "board").write_text(script.replace("/sys/class/net/eth0/address", str(d / "address")))
        env = dict(os.environ, PATH=f"{d}{os.pathsep}{os.environ['PATH']}")
        return subprocess.run(["sh", str(d / "board"), "ethernet", *args], env=env, capture_output=True, text=True)

    def modprobe(self, d, rc):
        (d / "modprobe").write_text(f'#!/bin/sh\necho "$*" > "$(dirname "$0")/args"\nexit {rc}\n')
        (d / "modprobe").chmod(0o755)

    def test_the_address_is_given_at_probe_and_checked_after_it(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            self.modprobe(d, 0)
            for got, rc in ((MAC, 0), (BEFORE, 1)):
                (d / "address").write_text(got + "\n")
                r = self.run_board(d, MAC.upper())
                self.assertEqual(r.returncode, rc, (got, r.stderr))
                self.assertEqual((d / "args").read_text(), f"dwmac-rockchip macaddr={MAC.upper()}\n")
            (d / "address").write_text(BEFORE + "\n")
            r = self.run_board(d)
            self.assertEqual(r.returncode, 0, "without an address: the driver's own one")
            self.assertEqual((d / "args").read_text(), "dwmac-rockchip\n")
            (d / "address").unlink()
            self.assertNotEqual(self.run_board(d).returncode, 0, "no eth0")

    def test_a_driver_that_does_not_load_fails(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            self.modprobe(d, 1)
            (d / "address").write_text(MAC + "\n")
            self.assertNotEqual(self.run_board(d, MAC).returncode, 0)


if __name__ == "__main__":
    unittest.main()
