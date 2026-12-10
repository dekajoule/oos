# ADR 0118: frames 0 and 1 of a long batch are checked once the settings stand, by default

- Status: proposed
- Date: 2026-12-10
- Category: hardware

## Context

Issue #5 found that frame 0 of a batch (held across the read-out and the arm) and now and then frame 1 (the first
trigger after the arm) can hold older memory. A batch of more than four frames therefore left both out unseen; a
shorter one gives them an edge check at the trigger point (issue #220). At slow time bases those two frames are most of
what the scope leaves out: on the DHO924S (2026-12-10) 56 of 445 records acquired a second at 1 ch 100 us/div, 65 of
770 at 4 ch 10 us/div, while the fork yottabytesolutions/oos (release v0.2.2) keeps them once its settings stand and
used 451 and 887 there. Pull request #1120 added the fork's rule as the opt-in `acq.frame0 = steady` (ADR 0010).

## Decision

Once the settings stand (the batch before read whole under the same stamp and settings, with no configuration and no
stop of an armed range since), the frames 0 and 1 of a batch of up to 128 frames (`STEADY_MOST`) get the edge checks of
a short batch and are kept where their edge is at the trigger point, by default; a longer batch keeps the rule of issue
#5. `acq.frame0 = steady` (the opt-in of #1120) checks them in a batch of any size, `acq.frame0 = drop` in
`/oos/system.conf` in none (the way back), and `acq.frame0 = keep` keeps every frame unchecked as before.
Once accepted, this record supersedes the opt-in clause of ADR 0010 for this function only; ADR 0010 stays as it is.

## Alternatives

- **Stay opt-in**: keeps a known loss of 7 to 14 % of the records at the slow views for a risk the unit run did not
  show (below).
- **`acq.read_lead = on` by default** (the two frames neither played nor read): at 4 ch 10 us/div about the same gain
  (+8 % on the DHO924S), none at 1 ch 100 us/div, where the read is not the bound; a play of several frames from frame
  2 is not yet verified on hardware. It stays an opt-in under `acq.frame0 = drop`.
- **Keep every frame unchecked** (`acq.frame0 = keep`): the same rates on the unit (443-444 and 754-762), without the
  checks that leave out a frame off the trigger point.

- **The checks for every batch size** (the fork's rule, `acq.frame0 = steady`): at 1 ch 5 and 50 ns/div and 2 ch
  1 us/div (some 265 frames a batch) the two frames are under 1 % of a batch, and one pair of sessions read 6 to 9 %
  lower with the checks while repeated pairs scattered +-10 % either way (DHO924S, 2026-12-10). 128 frames keeps every
  view that gained (batches of some 13, 24, 69 and 110) and reads the long batches exactly as with `drop`.

## Consequences

- The first batch after any change (settings, stamp, configuration, a stop of an armed range, a failed read) still
  leaves frames 0 and 1 out; so do triggers the check cannot judge, records longer than it decodes, SINGLE, the hardware
  average and the mask or zone unit.
- `acq.read_lead` has no effect unless `acq.frame0 = drop`.
- A batch of more than 128 frames reads as before; a view whose batches cross 128 frames with the trigger rate or the
  workers' grant switches between the two rules from batch to batch.
- A frame 0 joined with older memory, or a frame 1 whose pre-trigger part holds older memory behind an edge at the
  trigger point, passes the check (issue #5; unit 2026-11-19, 1 kpts, 10 us/div, a 1 kHz square: such a frame 1
  within a minute of infinite persistence). A stray trace in persistence on a unit, with any signal, is a reason to
  revisit the default.

## Verification

- **Verified on the unit** (a DHO924S, 2026-12-10, RAM builds of #1120 at e533350d9 and ba27d483a, perf configuration,
  the generator's 100 kHz square on CH1, Display Auto, two windows of 11 s, records used a second, the rule of #5 for
  every long batch against the checks): 1 ch 100 us/div 389-390 against 444-446, 4 ch 10 us/div 702-706 against
  750-757, 1 ch 10 us/div 1,520-1,524 against 1,564-1,571, 1 ch 1 us/div 8,332-8,334 against 8,380-8,428; 4 ch 1 us/div
  with Peak and 1 ch 5 ns/div within their scatter; records left out a second 46 to 109 against 0; late pictures 0 to
  0.5 % either way. 60 s of infinite persistence with the checks, Normal sweep: 4 ch 10 us/div (46,180 and 46,083
  records) and 1 ch 100 us/div (26,736): none left out by the checks, no trace off the edges of the signal's grid.
  The set-up of the stray frames of 2026-11-19 (the generator's 1 kHz square, 1 kpts, 10 us/div, Normal) with the
  checks, 6 minutes of infinite persistence: 351,047 of 351,047 records used, none left out by the checks, screenshots
  at 0, 3 and 6 minutes with one clean step at the trigger point and nothing at -38 us or elsewhere.
- **Not yet verified on hardware**: other signals and depths, a DHO804, runs longer than a minute, the paths after a
  self-calibration or a disarm between two batches.

## References

- [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md)
- [acquisition-start.md](../../protocols/acquisition-start.md), "Frames 0 and 1 of a batch"
- `ui/src/board/dho/hw/plan.rs` (`steady_most`, `steady_size`, `STEADY_MOST`, `judged_as`), `ui/src/board/dho/hw/batch.rs` (`BatchRun::frame0`,
  `stands`), pull request #1120
