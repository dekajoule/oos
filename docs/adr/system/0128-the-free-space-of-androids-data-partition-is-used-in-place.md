# ADR 0128: The free space of Android's data partition is used in place, when the owner asks for it

- Status: proposed
- Date: 2026-12-27
- Category: system

## Context

OOS has 16 MiB for its data (`/oos`, inside the stock `backup` partition). Owners want room for large files of their
own. On a 32 GB card the stock `userdata` partition takes 26 GiB and is nearly empty: on a DHO804 (verified on the unit,
2026-12-27) it is a plain ext4 filesystem without encryption, 0.25 GiB of files, 25 GiB free. The stock system has to
stay bootable (ADR 0011), and Android needs its files there.

## Decision

With `data.userdata = on` in the system settings, OOS mounts `userdata` as it is and offers one folder of it, `oos`, at
`/data`. Nothing is formatted or moved, OOS keeps nothing of its own there, and the key is off by default (ADR 0010).

## Alternatives

- **Format `userdata` for OOS.** Wins about 1 GiB, loses Android's files, and Android's start is then not certain.
- **Move `/oos` there.** The update, its rollback and the boot selection rely on `/oos` at its fixed place; a factory
  reset in Android would erase the settings and the calibration of OOS.
- **Change the partition table.** The `parameter` partition is never written (ADR 0009).

## Consequences

- OOS writes to a filesystem Android also uses. The two never run at the same time; `e2fsck -p` runs before each mount,
  and a filesystem it cannot repair by itself is left alone.
- `/data` can be missing at any start, and a factory reset in Android erases it: no part of OOS may depend on it.
- A board without this partition leaves `OOS_USERDATA_LBA` empty.
- Worth a second look when Android on a unit does not start after OOS used the partition.

## References

- `rootfs/initramfs/bin/oos-mount-userdata`, `rootfs/initramfs/bin/oos-data-close`, `rootfs/initramfs/etc/rcS`
- `tools/tests/test_userdata.py`
- [boot.md](../../boot.md), "Android's data partition"; ADR 0009, ADR 0010, ADR 0011
