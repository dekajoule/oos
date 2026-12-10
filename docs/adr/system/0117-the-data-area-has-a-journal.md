# ADR 0117: The data area has a journal; an existing one gets it on the owner's request

- Status: proposed
- Date: 2026-12-10
- Category: system

## Context

`/oos`, the 16 MiB data area of [boot.md](../../boot.md) ("First format"), was ext2 without a journal. On a DHO924S
(2026-12-10, verified on the unit) a power-off while oos-ui replaced its settings file left an inode that no directory
named and bitmap differences. `e2fsck -fp` refused them (status 4), `oos-mount-data` left `/oos` unmounted as it must,
the start went on without the owner's settings, and only `e2fsck -fy` by hand brought them back. The scope is switched
off at the mains, so such a cut is a normal event, not a fault.

The kernel already mounts the area with its ext4 driver (`kernel/config`: `CONFIG_EXT4_FS=y`,
`CONFIG_EXT4_USE_FOR_EXT2=y`, `CONFIG_JBD2=y`, no ext2 driver), which keeps a journal when the filesystem has one, and
`e2fsck -p` replays a journal before it checks. The feature `has_journal` alone (ext3's) is read by every ext3 or ext4
driver and every e2fsck, so older OOS builds, the rollback image and a computer with the card still mount and check the
area. A journal costs 1024 blocks, 1 MiB of the 16 at 1 KiB blocks, the least e2fsprogs makes.

Units in the field have an ext2 area made by earlier builds; a first format only reaches a new installation. Adding the
journal to an existing area writes metadata of the only copy of the owner's calibration and settings, and that write
has run on the host only. ADR 0010 keeps such a step off until a unit has shown it.

## Decision

An ext2 area without a journal gets one after the ordinary check and mount in two cases: it holds no owner data (no
start has finished on it, so no `/oos/setups`, and no file on it outside `lost+found`: a first format, or one a cut
stopped before its journal), which is on by default and ends with the first start that finishes, also when the journal
failed on it; or the owner set `data.journal = on` in `/oos/system.conf`, which is off by default. `oos-mount-data` then
unmounts the area, has e2fsprogs' `tune2fs` add the journal to a copy in RAM that passes `e2fsck -fn` before and after
and keeps 1 MiB free, writes the sectors that differ with the primary superblock last, each flushed, drops the kernel's
buffers and reads the whole area back. Any failure there leaves the area checked and mounted as it is. The first format
itself keeps the `mke2fs` options of the builds before the journal, so its intent is finished by an older build and by
this one alike. Nothing else changes in the check: `e2fsck -fp`, `e2fsck -fn` after status 1, unmounted after anything
worse.

**Exception to ADR 0010.** The journal of an area without owner data is on by default before a unit has shown it,
because such an area holds no owner data: it was all zero a moment before, and the worst a fault can do is leave an
empty filesystem to be formatted or repaired again, with nothing of the owner's lost. That reason does not hold for an
area with owner data, so there the key stays off by default; no state is kept that would let a later start take an area
with owner data for an empty one. The change merges only after a unit run that includes the first format of a cleared
area (the area backed up first), power cuts during a save on it, and the replay by the image's own static `e2fsck`
(e2fsprogs 1.47.2, arm64).

## Alternatives

- **Convert every existing area on the first start of the new build.** It reaches the units that have the problem, but
  the write has run on the host only; the owner can make it the default after a unit run, in a change of this record.
- **`tune2fs -j` on the card itself.** Its writes go through the page cache in no order the script controls, so a cut
  can leave the primary superblock before the rest. The copy in RAM with ordered, flushed writes avoids that; the host
  tests show `e2fsck -p` takes the states a cut of it leaves.
- **The journal inside the first format (`mke2fs -O has_journal`).** It changes the bytes the intent names, so a first
  format cut under one build would be refused by the other (an update's trial start and its rollback) and `/oos` stay
  down until the first build runs again. Adding the journal after an unchanged first format avoids that.
- **A retry file for a first format whose journal failed.** It kept asking after the first start had finished, so a
  later start could take an area with the owner's settings or calibration for an empty one. A failed first try now
  leaves the area to the key, and the log says so.
- **An intent sector, as the first format has.** Not needed: until the primary superblock is written the area is the
  old ext2 plus blocks it does not use, which `e2fsck -p` clears, and the setting, still on, is the restart.
- **Full ext4 (extents, checksums).** Older builds and other tools would see features beyond ext3, for no gain at 16
  MiB.
- **Keep ext2 and repair with `e2fsck -y` at start.** A forced repair can drop files without a word; a journal replays
  whole changes instead.

## Consequences

New installations get the journal on the start that formats them; `rootfs/build-fsck.sh` builds `tune2fs` beside
`e2fsck` and `mke2fs` (one more static binary in the image). Existing units stay ext2, with the fault above, until their
owner sets the key. The first format and the conversion are host-tested with e2fsprogs 1.47 on a 16 MiB file
(`tools/tests/test_data_journal.py`: the cut replace refused on ext2 and replayed with a journal, a cut in every write
of the conversion, failed reads, checks, writes and read-backs, too little space, and a first format cut under this
build and finished by the build before and the other way round); neither is verified on hardware yet. A failure that
repeats on every start costs that start the conversion's time; the owner stops it by taking the key out. The unit run
that would make the conversion the default: an existing ext2 area converted with the key, the files and `e2fsck -fn`
checked, power cuts while a setting is saved, and a first format of a cleared area. A journal does not keep data a cut
caught before its transaction was committed (the last few seconds of a save).

## References

- `rootfs/initramfs/bin/oos-mount-data`, `rootfs/build-fsck.sh`, `boot/build-dev-image.sh`
- `tools/tests/test_data_journal.py`, `tools/tests/test_data_first_format.py`
- [boot.md](../../boot.md), "First format" and "Journal"; ADR 0009 (the areas OOS never writes; this one is its own),
  ADR 0010 (off by default until verified on a unit)
