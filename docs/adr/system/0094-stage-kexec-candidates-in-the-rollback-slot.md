# ADR 0094: Stage a signed kexec candidate in the rollback slot

- Status: proposed
- Date: 2026-11-30
- Category: system

## Context

Carrying an entire update package alongside its own kernel and ramdisk duplicates most of the kexec payload.
Relocation time can consume the watchdog margin. The existing rollback region can hold the verified candidate
without changing recovery or the boot selection. This staged transaction is host-tested only, not yet verified on hardware.

## Decision

A signed receiver capability permits staging a candidate in the existing rollback slot, carrying its signed header
into the trial kernel. The receiver verifies the candidate using its own trusted keys before saving the confirmed
recovery image as rollback and installing the candidate through the ordinary update transaction (ADR 0012).

Recovery stays intact until the candidate reaches rcS. A staged candidate is never recorded as a rollback image.
Slot ownership is persisted before writing, so an interrupted stage can be retried without appropriating unknown data.
Recovery writes select stock first and are read back before arming OOS. Interrupted completion is reconciled against
actual image hashes before counting a trial. The first card start remains the first trial start.

Both loaders refuse an arithmetic overflow of the payload. The staged handoff is held to a finite ceiling; the
whole-package handoff only warns above it, because a full image's package already makes about as much and refusing
it would refuse installs that work. Unit measurements must show at least five seconds between watchdog
takeover and expiry, including last-ping age, shutdown, relocation and kernel start. Size limits alone do not prove
that margin; changing the boot path or increasing the ceiling requires new evidence.

## Alternatives

Carry the whole package: retained for legacy receivers and signing-key transitions, with a warning above the ceiling.
Write recovery before testing the new kernel: rejected because a kernel that hangs before rcS could strand the owner.

## Consequences

Staging replaces an older rollback image. It therefore requires a different, valid and confirmed or hand-installed
image in recovery, and no trial pending; otherwise the whole package is carried instead. That image becomes
rollback only after the candidate starts successfully. Failed staging leaves recovery bootable, but the older rollback
image may be lost. Existing update records remain readable.

No partition is added and none of the protected areas in ADR 0009 is written. Unit acceptance still needs same-tree
and changed-tree staged installs, interruption tests, rollback and a measured watchdog margin before release.

## References

[update.md](../../update.md), ADR 0012, `hal/src/update/kexec/`, `hal/src/update/mod.rs`, `fpgad/src/bin/oos-update.rs`.
