# ADR 0113: the played window of the live compression is on by default

- Status: proposed
- Date: 2026-12-09
- Category: hardware

## Context

ADR 0010 merges a hardware function switched off until it was seen working on a unit. The played window (a compressed
batch reads the screen and its margins around the trigger point instead of the whole record, key `acq.play_window`,
[record-play.md](../../protocols/record-play.md) 3.4) was off under that rule. It was then measured on the DHO924S (see "Verification"), and the owner decided on 2026-12-09
that it is on by default.

## Decision

The played window is on by default, wherever the live compression is on and a crop saves at least one group of 8 x k
samples. `acq.play_window = off` in `/oos/system.conf` (or `OOS_PLAY_WINDOW=0`) is the way back; a line of an earlier
opt-in, `acq.play_window = on`, stays on. A stored value always wins over the default, so a restored `system.conf` keeps
what its owner chose. Once accepted, this record supersedes the opt-in clause of ADR 0010 for this function only; ADR
0010 stays as it is.

## Consequences

- The `acq.play_window` row of ADR 0010 reads "off by default; not yet verified on hardware" and is outdated for this
  function once this record is accepted, as the rows of ADR 0110 and ADR 0111 are for theirs.
- A compressed live batch no longer holds samples outside the screen, its margins and the trigger point: the records
  that follow in the picture are those of the crop. STOP, Single, the raw read for the measurements, segments, average,
  LA, zoom and records above 1 M points read the whole record as before.
- A trigger edge farther from the hardware trigger point than the margin is not found in the crop; the hardware point
  stands.
- A unit where the crop loses records, shows another picture or times out is a reason to revisit the default.

## Verification

How each fact is known (ADR 0015):

- **Verified on the unit** (a DHO924S, 2026-12-09, a RAM build of main at the head of pull request #1022, the perf
  configuration, `acq.play_window` off against on, three runs of 12 s per view): 1 channel, 10 us/div (k 15): 973 ->
  1,236 records used a second (x1.27), crop `lo 10920 n 78142 k 15`, `refused 0`. 4 channels, 10 us/div: 585 -> 584
  (x0.998), no crop. The pictures of a STOP (10 us/div, offset 20 us, 5 us/div) and of a Single are the same as with
  the switch off (949 of 949 columns; 821 of 949 at 20 us/div, in both phases); no read time-out (`dma timeouts` 0)
  through STOP and Single. The bench check `playwindow.py` passed 26 of 26 checks.
- **Measured by the co-maintainer** on a second scope (a DHO804): +20 % at 1 channel and 10 us/div, no view slower.
- **Not measured:** 1 channel at 100 us/div and 1 ms/div with the switch (an earlier measurement for another change
  showed +4 % and -4 %), long runs. Other depths, delays and models: not verified on hardware.

## References

- [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md)
- [ADR 0110](0110-live-compression-is-on-by-default-where-the-policy-gains-from-it.md) and
  [ADR 0111](0111-thread-placement-and-the-xdma-interrupt-routing-are-on-by-default.md), the same step for live
  compression and thread placement
- `ui/src/board/policy/compress.rs`, `ui/src/board/dho/hw/settings.rs`, [docs/fork/compress.md](../../fork/compress.md)
- Pull requests #1030 (the switch) and #1043 (the default)
