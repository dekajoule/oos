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

- Verified on the unit, DHO924S, 2026-12-15, builds before this record (the setting opt-in, unset meaning off): 3 of 3
  kexec installs with `update.warm_restart = on` restarted by themselves. Two of them are recorded with their trial
  start: an upgrade and a downgrade, and both confirmed. One install with the setting unset ended at the message
  screen, as that earlier rule said.
- Verified on the unit, DHO924S, 2026-12-15, a build with this record's rcS (byte for byte):
  - without the key: the scope restarted by itself about 43 s after the install command, and the trial start
    confirmed itself at about 86 s of uptime. No message was shown, and there was no `/tmp/oos-install.end` and no
    `oos-console`.
  - with `update.warm_restart = off`: the install start stopped and did not restart. The scope answered ping, without
    SSH, as an install start does. What the panel showed is not yet confirmed. This run shows that `off` is honoured;
    it is no evidence for the default.
- A contributor's DHO924S: 6 of 6 kexec installs with the setting restarted by themselves and confirmed their trial
  (98 to 102 s from the install command to the confirmation).
- Verified on the unit, a contributor's DHO804, 2026-12-22, after this record was written: 1 of 1 kexec install without
  the key, from 0.2.3 to a build with this record's rcS, restarted by itself and confirmed its trial 98 s after the
  install command. The next power-on, from off, started the new build too (persist mode). Not run there:
  `update.warm_restart = off`, a handoff from the rollback slot (0.2.3 hands over the whole package), a rollback.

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
- The start after the install is the trial start now, not a stop the user ends by switching off. A user who
  switches off and on before the confirmation (about two minutes, out of habit or from older notes) leaves the
  trial unconfirmed: stock starts next, and the next OOS start rolls the update back. The documents and the install
  texts say to leave the scope on until it has confirmed.
- A restart that hangs after rcS has ended (in init's shutdown or the kernel) can show no message. Before it
  requests the restart, rcS writes a line to the kernel log, which the panel and the serial console show: the update
  is installed, and to switch off and on if the screen still shows this after two minutes. The kernel log never
  waits for a console, so the line cannot hold up the restart.
- Only the value `off` stops the restart; `OFF`, `0`, `false`, `no` and an empty value restart. That is the rule
  of the other keys whose way back is `off`, and it fails toward the verified default.
- Not verified: the warm restart of an image with the UHS device tree, when the install start ran the card at
  1.8 V (`docs/boot.md` lists a warm restart from a card left at 1.8 V as not verified). This record adds no new kind
  of restart; it only makes this one more frequent. A UHS unit that does not start after an update is a reason to look
  here.
- A DHO800 where the restart fails, hangs or starts the wrong build is a reason to look again: one run on one DHO804
  is all that is known of that series.

## References

- [ADR 0010](../hardware/0010-unverified-hardware-functions-are-opt-in.md),
  [ADR 0012](0012-signed-updates-with-trial-start-and-rollback.md),
  [ADR 0094](0094-stage-kexec-candidates-in-the-rollback-slot.md)
- `rootfs/initramfs/etc/rcS` (the exit-10 branch), `rootfs/initramfs/bin/oos-console`,
  `fpgad/src/bin/oos-update.rs` (`boot`, `finish_kexec`), `tools/tests/test_kexec_install_start.py`
- [docs/update.md](../../update.md#trial-start-by-kexec)
