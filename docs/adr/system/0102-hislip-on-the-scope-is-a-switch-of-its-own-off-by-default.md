# ADR 0102: HiSLIP on the scope is a switch of its own under Remote services, off by default

- Status: proposed
- Date: 2026-12-07
- Category: system (touches code: ADR 0022)

Amends ADR 0024 for the scope. When this record is accepted, ADR 0024 becomes "accepted, amended by ADR 0102".

## Context

ADR 0024 keeps HiSLIP (IVI-6.1, TCP 4880) off the scope: VXI-11 is what older VISA installations and LXI tools
expect, and two transports on the scope double what has to be checked on the unit. It leaves HiSLIP on the scope open
for a later record. The transport itself is the same code on the scope as on a computer (`ui/remote/src/hislip.rs`,
the one SCPI interpreter behind it, ADR 0022) and is tested on the host; a VISA session over HiSLIP on a scope is not
yet verified on hardware. A user who wants a `hislip0` resource on the scope has no way to get one. ADR 0025 gives
every network service its own switch and the `net.allow` check.

## Decision

- **A switch of its own.** System > Network > Remote services > HiSLIP (`remote.hislip` in `/oos/system.conf`) opens
  and closes HiSLIP on the scope, independently of SCPI, VXI-11 and the web remote. Switched off, the port closes at
  once with its connections and sessions; its mDNS service (`_hislip._tcp`) and its line in the LXI identification
  go with the listener, as for VXI-11.
- **Off by default.** Nothing listens on 4880 on a scope unless its owner switches it on: that is the scope's
  behaviour up to now, and HiSLIP has not run on a unit (ADR 0010's rule, applied to a network service). An invalid
  value keeps it off.
- **A computer always serves HiSLIP**, as before: it has no VXI-11 in its place (ADR 0024); the switch counts on the
  scope only.
- **Tried again while its port is taken.** A port still held at the start (the oos-ui before, ending) is tried
  again once a second while the switch is on, as for the web remote and SCPI; discovery follows when it comes up.
- **The same limits as the other transports.** HiSLIP checks `net.allow` per connection and closes the connections a
  new list leaves out (ADR 0025). The firewall gets no port rule of its own: as for SCPI and VXI-11, a service switched
  off is a closed port, and the firewall limits by address.

This amends ADR 0024's "It does not serve HiSLIP" for the scope: the scope serves VXI-11 by default and HiSLIP only
with its switch.

## Alternatives

- **HiSLIP on by default, next to VXI-11:** one more open port on every scope for a transport that has not run on a
  unit, and a change of behaviour that would need an announcement first.
- **One switch for VXI-11 and HiSLIP together:** a user who wants only one of them could not have that, and VXI-11,
  which ran on a unit, would be tied to a transport that has not.
- **A firewall rule that drops 4880 while the switch is off** (as a fork of OOS does): defence for a port nothing
  listens on, a second place that must follow the switch (the firewall is run again after each change), and a rule
  the other services do not have. Worth adding for all switches at once if one is ever needed.

## Consequences

- VISA reaches a scope with the switch on at `TCPIP::<name>.local::hislip0::INSTR`, and finds it by `_hislip._tcp`.
- How it is known (ADR 0015): the switch, its setting and the closing and reopening of the listener with its
  sessions are tested on the host; HiSLIP on a scope, with the switch on or off, is not yet verified on hardware.
- When HiSLIP has run on units, a later record may switch it on by default; that is a change of behaviour and is
  announced in the changelog before.

## References

`ui/remote/src/hislip.rs` (`Server::set_open`), `ui/src/main.rs` (`hislip_listens`, `lan_servers`,
`remote_services`), `ui/src/ui/remote.rs`, `ui/system/src/sysconf.rs`, [network.md](../../network.md) 4, 5 and 6,
ADR 0010, ADR 0022, ADR 0024, ADR 0025. Credit: fork release v0.2.2 of yottabytesolutions/oos added a
`remote.hislip` switch, off by default.
