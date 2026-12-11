# ADR 0122: aimed batches are read back to back by default

- Status: proposed
- Date: 2026-12-11
- Category: hardware

Turns on by default what ADR 0121 added as `acq.flow`, after the run on the unit that ADR 0010 asks for.

## Context

ADR 0121 lets the views the lock holds to one batch a step, where the read bounds a batch, read their batches back to
back, each armed right after the read before and aimed at the step its own read makes. On the DHO924S (2026-12-11,
RAM builds, perf configuration, `bench/gate.py`, three runs a view, Auto sweep):

- 4 ch 10 us/div: 884 to 895 records a second in five sessions against 752 to 763 off and the fork's 887, late 0;
  1 ch 100 us/div 480 to 483 (444), 1 ch 10 us/div 1,625 to 1,633 (1,561 to 1,568), 1 ch 1 us/div 8,608 to 8,695
  (8,313 to 8,382);
- all 18 views of the parity set with the switch on, and off and on in one session where a view's number moved
  against another session: no view read fewer records, showed more late pictures or fewer pictures a second;
- STOP and Single at 4 ch 10 us/div and 1 ch 10 us/div gave the same pictures as off, without a c2h time-out; 60 s at
  1 kHz, 1 kpts, 10 us/div kept every record, without a stray trace.

At the last head of ADR 0121's pull request (one 15 s window a view, the unit reached over WLAN, Normal sweep): 4 ch
10 us/div 850 records a second against 757 off, 1 ch 1 us/div 8,480 against 8,316, late 0 both; STOP and RUN 50 times
in a row at 1 ch 1 us/div, Single and STOP in the Auto sweep without a signal as off; 60 s at 1 kHz, 1 kpts,
10 us/div 58,546 of 58,546 records used.

On a DHO804 (the co-maintainer's run at ADR 0121's head before the review, three runs a view in one session): 4 ch
10 us/div 812 against 689 off (the fork 879), 1 ch 10 us/div +3.7 %, 1 ch 1 us/div +4.6 %, but 4 ch 1 us/div -2.1 %
and 4 ch 1 us/div Peak -2.8 %, above that session's spread of 1.5 %.

## Decision

`acq.flow` is on by default. `acq.flow = off` in `/oos/system.conf`, or `OOS_FLOW=0` for oos-ui alone, is the way
back to ADR 0115's held fill and to batches of the live compression armed after the one before was fed.

## Consequences

- The pictures of those views hold one batch or two (24 or 48 records at 4 ch 10 us/div) and come a quarter of a step
  later on the mean (ADR 0121).
- A STOP published with new settings in the same pass as a batch of the live compression armed ahead loses the raw
  final frame and the views read again after it (ADR 0121, held by a host test). In the Normal sweep no batch of the
  live compression is armed ahead, so a STOP there keeps its record as with the switch off.
- Not yet checked on the unit with the switch on: what record a STOP keeps (its raw final frame, the views read again
  after it) at 4 ch 10 us/div when the trigger stops in the Normal sweep, when the Auto sweep runs without a signal,
  and when a time-base change comes with the STOP; the 18 views in the Normal sweep.
- The DHO804's small losses at 4 ch 1 us/div and Peak, where the workers and not the read bound a batch, are not seen
  on the DHO924S; a unit whose views read fewer records or show late pictures with the switch is a reason to look
  again.

## References

- [ADR 0121](0121-aimed-batches-can-be-read-back-to-back-each-armed-right-after-the-read-before.md),
  [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md),
  [ADR 0115](../code/0115-the-locked-cadence-stays-on-for-a-view-only-where-it-reads-as-many-records-as-the-free-run.md)
- `ui/src/board/dho/hw/plan.rs` (`flow_on`, `FLOW_OFF`)
