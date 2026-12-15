# ADR 0123: an update restarts by itself after its kexec install

- Status: proposed
- Date: 2026-12-15
- Category: system

Turns on by default the warm restart after a kexec install, which was opt-in (`update.warm_restart = on`) under
ADR 0010, after the runs on a unit that ADR 0010 asks for.

## Context

An update by kexec (ADR 0012, ADR 0094) starts the new build, which installs itself from that start (the install
start: rollback slot, `recovery`, read back, OOS armed). Its first trial start is the start after that. The install
start runs no acquisition, network or oos-ui, so it cannot become the trial start itself. Until now rcS ended there and
waited for a power cycle unless `update.warm_restart = on` was set. Users read that stop as a hung or failed update:
in 0.3.0-rc.1 it was a blinking shell prompt (reported on a DHO924S and on a DHO804); since then it is a screen that
says the update is installed and asks to switch the scope off and on.

With `update.warm_restart = on` rcS closes the data partition and restarts by `reboot` (once more as `reboot -f` when
that fails); a restart that fails falls back to the message. Evidence:

- Verified on the unit, DHO924S, 2026-12-15: 3 of 3 kexec installs with `update.warm_restart = on` restarted by
  themselves, an upgrade and a downgrade among them, both of which confirmed their trial start. The same session ran
  one install with the setting unset, which ended at the message screen as designed.
- A contributor's DHO924S: 6 of 6 kexec installs with the setting restarted by themselves and confirmed their trial
  (98 to 102 s from the install command to the confirmation).
- Not yet verified on hardware on a DHO800 (DHO804): no install with the setting has run there. Nothing on the
  install start's path is model-specific (rcS, `oos-update boot`, the install word; the board start-up is skipped in an
  install start), but that is assumed, not seen.

## Decision

After a successful kexec install the install start restarts warm into the new build's trial start by default.
`update.warm_restart = off` in `/oos/system.conf` is the way back to the stop with the message to power-cycle. The
owner accepted the default on 15 December 2026 with the DHO924S runs only.

## Alternatives

- Keep it opt-in until a DHO804 has run it: every update in the meantime stops and asks for a power cycle, on every
  model, which is what the reports were about; a failed restart falls back to that same stop anyway.
- Restart also after a failed install: what the power cycle then starts is the build before or stock Android, which
  the message says; doing it silently would surprise more than the message. Not done.

## Consequences

- An update ends with the new build running and confirmed, with no step at the scope. The message screen stays for
  `update.warm_restart = off`, a failed install and a restart that failed.
- The restart cannot repeat: rcS restarts only when `oos-update boot` exits 10, which needs the install word on the
  kernel command line and the handoff in RAM. The restart goes through the loader, whose command line has no install
  word, so the next start is the trial start, counted and judged as any other (a second unconfirmed start rolls back).
- A downgrade to a build before this record runs that build's install start, which still waits for a power cycle.
- A DHO800 where the restart fails, hangs or starts the wrong build is a reason to look again; until a run there, the
  documents say it is not yet verified on hardware on that model.

## References

- [ADR 0010](../hardware/0010-unverified-hardware-functions-are-opt-in.md),
  [ADR 0012](0012-signed-updates-with-trial-start-and-rollback.md),
  [ADR 0094](0094-stage-kexec-candidates-in-the-rollback-slot.md)
- `rootfs/initramfs/etc/rcS` (the exit-10 branch), `rootfs/initramfs/bin/oos-console`,
  `fpgad/src/bin/oos-update.rs` (`boot`, `finish_kexec`), `tools/tests/test_kexec_install_start.py`
- [docs/update.md](../../update.md#trial-start-by-kexec)
