# ADR 0121: aimed batches can be read back to back, each armed right after the read before

- Status: proposed
- Date: 2026-12-11
- Category: hardware

Builds on ADR 0115 (the lock per view by its rate) and ADR 0088 (decision 1: the board plans its fill against the
screen's steps). Opt-in under ADR 0010.

## Context

At 4 ch 10 us/div (k 7, the played crop) the DHO924S read 750 to 768 records a second where the fork
yottabytesolutions/oos (release v0.2.2) reads 887 (parity gate, Display Auto). Both read a record in the same time:
the FPGA plays every sample of it, 0.96 to 0.97 ms, and the ring takes some 0.14 ms a record to fill (verified on the
unit: the fork's status line and `acq.cadence_log`). That bounds either to some 900 records a second.

Under the lock (ADR 0115) a step holds one batch held to its slot. On the unit (2026-12-10/11, `acq.cadence_log`) a
30.8 ms step held 2.5 to 2.8 ms from the read to the next ring (the intake, the funding and a fresh arm: batches of the
live compression are not armed ahead, so the ring of the last batch stays for the raw read of its newest frame and a
STOP), the ring's fill and a hold to the slot of some 5 ms, and 23 ms of read for some 24 records. One batch a step
cannot reach 887: that needs 27.3 records in a step, 30.2 ms of fill and read, with no way and no scatter. The free
run read 816 to 835 with a third of its pictures late (its batches longer than a step, not aimed at one).

The fork's cadence (its behaviour, from its status line): no hold, a fill that a full ring ends at once, batches of 19
records back to back, 46 to 47 of them a second, a step showing one batch or two, never none.

## Decision

With `acq.flow = on` in `/oos/system.conf` (or `OOS_FLOW=1`; off by default), where the lock is on for the settings
and the read bounds a batch (the workers grant, and its plan allows, more records than a step's read leaves room
for):

1. a batch arms as many records as its way, fill and read take in fifteen sixteenths of a step
   (`ReadCost::frames`), so that batches read back to back end in every step;
2. its fill is not held: a ring that holds every record armed ends it, and its read follows at once (`Slot`); the
   acquisition thread does not draw for the workers in it;
3. its admission is told the fill and read of those records and a quarter of a step more (`ReadCost::source_us`), and
   the workers aim it at the step its own read makes, the step of the batch before included
   (`Ledger::step_shared`; a target two steps after the last one takes the step between), so that two batches whose
   reads end in one step are shown together and no step is left without one;
4. batches of the live compression are armed ahead too, in the Auto sweep, right after the read: the periodic raw read
   of the newest frame (`RAW_PERIOD`) takes its bytes first and decodes them after the feed, while the next ring fills;
   a STOP that finds such a batch armed ahead reads it as a RUN would and holds on the next pass, so the record it keeps
   and the views after it are read from the ring as without the switch. Not while a STOP is asked, nor where the deep
   measurements want a window of the record.

Where the workers' grant bounds a batch (their drawing already takes the step), where its plan does (the frame ring,
1000 per ratio: batches back to back would be shorter than a step, each with its way; 1 ch 5 ns/div and 50 ns/div
read 9 and 5.5 % fewer records a second so on the DHO924S, 2026-12-11) or where the lock is off, nothing changes but
item 4.

## Alternatives

- **Arming compressed batches ahead alone** (item 4 under the lock): +0.6 % at 4 ch 10 us/div on the unit
  (2026-12-10). The held fill gives the time back to the slot.
- **Letting the lock go where the free run reads more** (`acq.lock_late_pct`): 830 to 835 at 4 ch 10 us/div, every
  third picture a repeat.
- **K batches a step of a fixed count** (`ReadCost::split` before ADR 0115): each batch's way K times a step for the
  same records.
- **A second ring for the next batch** (the FPGA's ping-pong slot, first frame at `max_frames`): the play of one batch
  and the fill of the next cannot overlap on one FSM; the gain would be the raw read's alone, with a new register
  sequence. Not needed for parity.

## Consequences

- Pictures hold one batch or two (24 or 48 records at 4 ch 10 us/div), as the fork's; the lock's even pictures are
  given up for the records, where this is on.
- A picture is shown a quarter of a step later on the mean (the margin of item 3).
- A STOP with a compressed batch armed ahead takes one batch longer (one read, some 25 ms).
- A STOP published together with new settings (one pass) finds the batch armed ahead under other settings: the pass
  goes to the hold, which disarms it, and as for every disarm the ring of the batch before is given up
  (`Armed::invalidate`): that STOP keeps the record of pairs, without its raw final frame and without views read again
  from the ring (docs/fork/stop-exact.md). Not in the Normal sweep: there a batch armed ahead whose trigger never comes
  would be disarmed by every STOP the same way, so no compressed batch is armed ahead in it.
- The raw read of the newest frame delays the feed of its batch by the read (some 1.2 ms at 4 ch 10 us/div).
- Late pictures above the default's, a STOP or Single picture that is not whole, a read time-out, or counts of
  `:SYSTem:PIPeline:COUNt?` that do not add up are each a reason not to turn it on by default.

## Verification

- **Host:** `cadence_tests::batches_read_back_to_back_fill_every_step_and_read_more` (the cadence model of 4 ch 10
  us/div: 910 records a second against 782 locked, none late or kept); `grant_tests` of the board (`ReadCost::ask` and
  `frames` with the switch, the slot the board runs not holding its fill:
  `a_slot_read_back_to_back_does_not_hold_its_fill`) and of the drawing pipeline (`Ledger::step_shared`, and through the
  admission: `a_batch_read_back_to_back_is_aimed_at_its_own_step_through_the_admission`); `liverun::flow` (the STOP with
  a compressed batch armed ahead, a STOP published with new settings, the Normal sweep, the switch opt-in);
  `recovery_tests::with_flow_a_failed_raw_read_arms_nothing_over_its_ring`.
- **Unit:** see the pull request.

## References

- [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md),
  [ADR 0115](../code/0115-the-locked-cadence-stays-on-for-a-view-only-where-it-reads-as-many-records-as-the-free-run.md)
- [docs/protocols/acquisition-start.md](../../protocols/acquisition-start.md),
  [docs/fork/compress.md](../../fork/compress.md), [docs/fork/stop-exact.md](../../fork/stop-exact.md),
  [docs/draw-pipeline-plan.md](../../draw-pipeline-plan.md), step 3d
- `ui/src/board/dho/hw/plan.rs` (`flow_on`, `ReadCost::frames`, `ReadCost::source_us`, `Slot`, `prearm_compressed`,
  `Armed::compressed_ahead`), `ui/src/board/dho/hw/batch.rs` (`BatchRun::raw_before_prearm`), `ui/src/board/dho/hw.rs`
  (`Loop::pass`), `ui/src/drawpipe/ledger.rs` (`Ledger::step_shared`)
