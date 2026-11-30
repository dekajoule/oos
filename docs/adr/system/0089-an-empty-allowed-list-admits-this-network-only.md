# ADR 0089: An empty Allowed list admits this network only, not every address

- Status: accepted (2026-11-30, by the maintainer)
- Date: 2026-11-29
- Category: system

## Context

ADR 0025 says: without `net.allow` everyone on the network is allowed, and `oos-firewall` then loads no rule set.
That fits a scope on a bench LAN behind a router. With `net.ipv6 = on` it does not: the scope has global IPv6
addresses, and the web remote (with `POST /update`), SCPI and VXI-11 answer on them from anywhere the prefix is
routed. Found in an audit of the IPv6 support; not yet reproduced on a unit, which needs a network that routes a
global prefix to it.

## Decision

Without `net.allow`, or with an empty one, `oos-firewall` admits this network only: loopback, the computer on the rear
USB port, link-local (169.254.0.0/16, fe80::/10) and the prefixes the scope learns on its links at run time, IPv4 and
IPv6. A wider access is set explicitly, up to `0.0.0.0/0,::/0`. This amends the last sentence of ADR 0025's third
point; the rest of ADR 0025 stands.

- IPv4 on-link prefixes are the routes without a gateway that are not on `lo` or the USB link. One shorter than /16
  counts only inside 10.0.0.0/8 or 172.16.0.0/12, so a DHCP server that hands out a huge mask cannot open the scope to
  the internet. IPv6 keeps the `onlink6` rule (/48 to /128).
- The watcher of the on-link prefixes runs with an empty list too, so the set follows the network within 10 s.
- An explicit list keeps its meaning exactly.

## Alternatives

- **Only close IPv6 without a list:** fixes the exposure, but leaves two meanings of "no list" side by side, and an
  IPv4 address on a routed network would still be open.
- **Everything closed without a list:** a new scope would not be reachable for the scripts it is bought for (the
  reason ADR 0025 did not do it).

## Consequences

- A scope on a routed lab network with hosts in other subnets needs `net.allow` for them; the Remote services page
  says "this network" for an empty list, and [network.md](../../network.md) 6 says how to widen it.
- oos-ui's second check (`netacl`) follows the same rule for an empty list: loopback, link-local, and the networks of
  the interfaces that are up (IPv4 with the same length rule) and the `onlink6` prefixes, so the changing paths stay
  closed to other networks if the firewall does not load. A rule set nft refuses ends closed.
- Right after the start, until the watcher's first look (at most 10 s), only link-local and USB get in.
- How it is known (ADR 0015): the rule sets load into a Linux kernel in an arm64 container (`tools/fw-sim.sh`); the
  behaviour on a unit is stated in the pull request.

## References

`rootfs/initramfs/bin/oos-firewall`, `tools/fw-sim.sh`, [network.md](../../network.md) 6, ADR 0025, ADR 0054.
