# ADR 0113: the played window of the live compression is on by default

- Status: proposed
- Date: 2026-12-09
- Category: hardware

## Context

ADR 0010 merges a hardware function switched off until it was seen working on a unit. The played window (a compressed
batch reads the screen and its margins around the trigger point instead of the whole record, key `acq.play_window`,
[record-play.md](../../protocols/record-play.md) 3.4) was off under that rule. It has now been verified on the DHO924S
(unit run 2026-12-09, the build of pull request #1030 with and without the key, three runs each): at 1 channel and
10 us/div (k 15, 100 k points) the records used a second rise from 1,149 to 1,386 (+20.6 %) with a crop of 78,142 of
100,000 points, no crop refused and no read time-out; 4 channels at 10 us/div (k 7) stay level (759 and 761); the
pictures of a STOP (10 us/div, an offset, 5 us/div, 20 us/div) and of a Single have the same columns as without the key
and are read whole. Other models, depths and delays are not yet verified on hardware.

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

## References

- [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md)
- [ADR 0110](0110-live-compression-is-on-by-default-where-the-policy-gains-from-it.md) and
  [ADR 0111](0111-thread-placement-and-the-xdma-interrupt-routing-are-on-by-default.md), the same step for live
  compression and thread placement
- `ui/src/board/policy/compress.rs`, `ui/src/board/dho/hw/settings.rs`, [docs/fork/compress.md](../../fork/compress.md)
- Pull request #1030
