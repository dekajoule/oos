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
- `acq.read_lead` acts only with `acq.frame0 = drop`: the frames a batch records are known only after its fill, and a
  batch planned over 128 frames (1 ch 100 us/div plans 447) can record some 13.
- A batch of more than 128 frames reads as before; a view whose batches cross 128 frames with the trigger rate or the
  workers' grant switches between the two rules from batch to batch.
- A frame 0 joined with older memory, or a frame 1 whose pre-trigger part holds older memory behind an edge at the
  trigger point, passes the check (issue #5; unit 2026-11-19, 1 kpts, 10 us/div, a 1 kHz square: such a frame 1
  within a minute of infinite persistence). A stray trace in persistence on a unit, with any signal, is a reason to
  revisit the default. On 2026-12-10 that step did not reproduce on the DHO924S, not even with `acq.frame0 = keep`
  ("Verification").

## Verification

- **Verified on the unit** (a DHO924S, 2026-12-10, RAM builds, perf configuration, the generator's 100 kHz square on
  CH1, Display Auto, records used a second). The default with its bound (a build of 632a7ede0; the heads after it change
  documentation, tests and comments only) against `acq.frame0 = drop` on the same build, three windows of 11 s: 1 ch 100
  us/div 442-445 against 388-389, 4 ch 10 us/div 756-759 against 701-708, 1 ch 10 us/div 1,561-1,571 against
  1,524-1,530, 4 ch 1 us/div 4,519-4,531 against 4,453-4,550; records left out a second 0 against 45 to 84 in these
  views; late pictures 0 to 0.5 % either way. Views with batches over 128 frames leave out frames 0 and 1 as before. The
  checks on every batch (builds of #1120 and of this record's first head, `acq.frame0 = steady` or the default without
  its bound): the 18 fork views against `drop`, three runs, with the scatter at 1 ch 5 and 50 ns/div and 2 ch 1 us/div
  that led to the bound ("Alternatives").
- **Stray frames.** 60 s of infinite persistence each at 4 ch 10 us/div (46,180 and 46,083 records) and 1 ch
  100 us/div (26,736) with the checks (builds e533350d9 and ba27d483a of #1120): none left out by the checks, no trace
  off the edges of the signal's grid; a 100 kHz square cannot show the step of 2026-11-19. That set-up, 1 kpts,
  10 us/div, Normal, infinite persistence: (a) the 1 kHz square of 0 to 3.3 V, edge at 1.65 V, the checks on every
  batch (ba27d483a; armed ahead, a record of 1 kpts is not compressed), 6 minutes, 351,047 records; (b) the 1 kHz
  square of 2 Vpp around 0 V, edge rising at 0 V as on 2026-11-16 and 11-19, the default with `acq.prearm = off`
  (armed after the read, as the compressed views are; the build of 632a7ede0), 6 minutes, 350,109 records; (c) the
  control of (b) with `acq.frame0 = keep`, 3 minutes, 176,646 records. None left out by the checks in any of them;
  the screen at the start, the middle and the end showed one clean step at the trigger point. The step of 2026-11-19
  did not reproduce on this build even with `keep`: the runs show no stray trace with the checks, not that the checks
  would catch one.
- **Not yet verified on hardware**: other signals and depths, a DHO804, runs longer than a minute, the paths after a
  self-calibration or a disarm between two batches.

## References

- [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md)
- [acquisition-start.md](../../protocols/acquisition-start.md), "Frames 0 and 1 of a batch"
- `ui/src/board/dho/hw/plan.rs` (`steady_most`, `steady_size`, `STEADY_MOST`, `judged_as`),
  `ui/src/board/dho/hw/batch.rs` (`BatchRun::frame0`, `stands`), pull request #1120
