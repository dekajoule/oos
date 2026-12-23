# ADR 0126: The data area repairs the leftovers of a cut by itself, and nothing else

- Status: proposed
- Date: 2026-12-22
- Category: system

## Context

`/oos` is checked with `e2fsck -fp` at every start, and anything worse than status 1 left it unmounted
([boot.md](../../boot.md)). An area without a journal (every area with owner data unless `data.journal = on`, ADR 0117)
can be left by a power cut with a file whose inode was written but not its directory entry: an unattached inode, with
the bitmap bits and free counts of the same cut. `e2fsck -p` refuses that (status 4). It was seen on a DHO924S twice:
2026-12-10 after a cut while oos-ui replaced its settings (ADR 0117), and in the issue reported 2026-12-17 after a mains
cut in the stop after an install with `update.warm_restart = off` (one 589-byte file, one block and one inode bitmap
difference, the free counts; verified on the unit with `e2fsck -fn` on a raw copy). Each time OOS ran with an empty RAM
state: no settings, a new SSH host key that refused the owner's key, an update trial that could not confirm itself. A
user without a shell cannot repair it, and it looks like a reset. `e2fsck -fy` by hand moved the file to `lost+found`
and fixed the counts; every other file was unchanged.

## Decision

After status 4, `oos-mount-data` runs `e2fsck -fn` and repairs with `e2fsck -fy` only when that check returns 4 and
every line it prints is one of a fixed list: unattached inodes (connected to `lost+found`, or cleared when empty),
block and inode bitmap differences, and free block and inode counts, each with its question declined, beside the
version line, the five pass headings and the summary. The repair must return 0 or 1 and a following `e2fsck -fn` must
return 0 before the mount. Anything else (another line, another status) leaves the area unmounted, as before. The
checks go to the log and to `/oos/oos-data-repair.log`, and the start-up screen warns.

No copy of the area is made before the repair. The only spare place is RAM, which the next power-off clears; another
place on the card would be a new write outside the area. For this class the copy would keep nothing: `e2fsck -fy`
writes a directory entry in `lost+found`, the inode's link count, the bitmaps, the group descriptors and the
superblock counts, and no byte of a file's data or of another directory, and the logged read-only check records the
state it found.

## Alternatives

- **Leave it to a person, as before.** Safe for the data, but the scope then runs without its settings and keys, which
  for a user without a shell is a reset that cannot be undone from the screen.
- **`e2fsck -fy` after any status 4.** It also "repairs" damage whose repair loses data (a directory, shared blocks,
  blocks outside the area) without anyone seeing the state before. The fixed list keeps those for a person.
- **The journal for every area by default.** It prevents the class instead of repairing it, at 1 MiB of the 16 and a
  first write of metadata of the owner's only copy on every unit in the field, which has run on the host only. ADR 0117
  keeps it the owner's choice until a unit has shown it; this record does not change that.
- **A copy of the area to RAM before the repair.** It is gone at the next power-off, when the owner would look for it.

## Consequences

The lines are those of e2fsprogs 1.47; a new e2fsprogs that changes a message makes the class not match, which is the
old behaviour (unmounted), not a wrong repair. A file found in `lost+found` keeps its content but not its name: the
owner has to put it back, and the start-up warning and the wiki say where. Problems `e2fsck -p` repairs itself before it
stops (an entry of a deleted inode, a link count) were repaired before this record as well. The rule is host-tested
with e2fsprogs 1.47.2 under BusyBox and GNU tools; it is not yet verified on hardware. Worth a second look when a unit
shows status 4 with lines outside the list after an ordinary cut, or when the journal becomes the default.

## References

- `rootfs/initramfs/bin/oos-mount-data` (`leftovers`, `repair`), `rootfs/initramfs/etc/rcS`
- `tools/tests/test_data_repair.py`, `tools/tests/test_data_journal.py`
- [boot.md](../../boot.md), "Repair after a cut"; ADR 0117
