# ADR 0092: The image's busybox has the applets the host tools run over SSH, flock among them

- Status: proposed
- Date: 2026-11-30
- Category: system

## Context

ADR 0078 builds the image's busybox from source and keeps the choices of Ubuntu's package, apart from the network
servers it takes out. Ubuntu's package has `flock` off. `tools/bench-power.sh` (ADR 0070) holds the scope's update
lock over SSH with `flock -n /oos/update/state.lock -c '...'` while it cuts the power, and ADR 0070 says that the
scope's busybox has `flock` "is assumed". It does not: on the unit `flock` answered "not found", exit 127 (verified on
the unit, DHO924S, build 20261129-221558, 2026-11-29), so the tool refused every cut and had never run against a
scope. `tools/busybox-applets.py` checks the commands of the image's own scripts and programs; a command that a tool
on the developer's computer sends over SSH is not among them, so nothing caught it.

## Decision

The image's busybox has every applet that a host tool in `tools/` runs on the scope over SSH, also where Ubuntu's
package leaves it out; `flock` is the first. Such an applet is on in its own group of `rootfs/busybox.config`, with its
reason, and a test of the tool checks the command it sends against `rootfs/busybox.applets`. This amends ADR 0078's
"everything else keeps the choices of the package the image had" and its count of 271 applets (272 with `flock`), and
replaces ADR 0070's assumption about `flock`.

## Alternatives

- **Hold the lock with `oos-update` itself** (a command that takes the lock and waits): the lock's owner would provide
  it, but it is code in `fpgad/` for a job one applet does, and the tools would need a new build of `oos-update` as
  well.
- **Cut without the lock**, checking only that no `oos-update` runs: an update that starts between the check and the
  cut could be cut in its write, which ADR 0070 rules out.

## Consequences

- `bench-power.sh` can take the lock on images built with this decision; against images up to 0.2.3, and builds of
  the tree before it, it still refuses every cut, as before.
- The lock, the outlet's `off` while it is held, and the refusal while another session holds it ran on the unit
  (2026-11-29, build 20261129-235438, with a stand-in outlet that switched nothing); a real outlet has not.
- `tools/tests/test_bench_power.py` reads the tool's `lock_cmd` with the shell reader of `tools/busybox-applets.py`,
  including the command `flock -c` runs, and fails on a word the image's busybox leaves out. Another tool that runs a
  command on the scope over SSH gets such a test too. A review of the tools on 2026-11-29 found no other that needs
  an applet the image leaves out.
- An applet that is turned on can add to the image; with `flock` the static binary stayed at 1,050,400 bytes (the
  fork's CI builds of 2026-11-29 before and after it).

## References

`rootfs/busybox.config`, `rootfs/busybox.applets`, `tools/bench-power.sh`, `tools/tests/test_bench_power.py`,
`tools/busybox-applets.py`, [device-testing.md](../../device-testing.md) (Power at the bench), ADR 0070, ADR 0078.
