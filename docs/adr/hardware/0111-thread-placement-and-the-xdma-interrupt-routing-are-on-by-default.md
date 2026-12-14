# ADR 0111: thread placement and the xdma interrupt routing are on by default

- Status: proposed
- Date: 2026-12-08
- Category: hardware

## Context

ADR 0010 merges a hardware function switched off until it was seen working on a unit. Thread placement (the frame
loop and the GPU helper on the first big core, the acquisition thread on the second, the xdma interrupts on the little
cores by `oos-irq-place`; key `perf.place`) was off under that rule. It has now been verified on the DHO924S (unit run
2026-12-08, the same build with and without `perf.place = off`): the frame loop and the GPU helper sit on cpu4 only,
the acquisition thread on cpu5 only, no other busy thread on either; the step times and the gap p95 of the flicker
meter are lower with placement on (1 channel at 1 us/div: step p95 3.9 against 4.8 ms, gap p95 45 against 59 ms), and
the records a second stay within ±7 % in every view. `oos-irq-place` moved the xdma interrupt to the little cores and
did nothing with `perf.place = off`; with xdma in poll mode (the default) the move changes nothing at run time.

## Decision

Thread placement and the xdma interrupt routing are on by default. `perf.place = off` in `/oos/system.conf` is the
way back to the old shared-big-core placement: the frame loop and the acquisition thread share both big cores, the GPU
helper goes to every core and the interrupts stay where they are. It does not remove all affinity, because `main.rs`
and `start_gpu` still call `pin_to_big_cores()` whatever the key says. Once accepted, this record supersedes the
opt-in clause of ADR 0010 for this function only; ADR 0010 stays as it is.

## Consequences

The `perf.place` row of ADR 0010 reads "off by default" and is outdated for this function once this record is
accepted. Other functions of that table stay opt-in. Threads the frame loop starts later inherit cpu4; one that turns
out to compete with the frame loop there is moved off it on its own. A unit where placement loses waveforms or frame
time is a reason to revisit the default.

## References

- [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md)
- [ADR 0110](0110-live-compression-is-on-by-default-where-the-policy-gains-from-it.md), the same step for
  live compression
- `ui/system/src/placement.rs`, `rootfs/board/dho/bin/oos-irq-place`, [docs/fork/perf-plan.md](../../fork/perf-plan.md)
  item 6
- PR #954
