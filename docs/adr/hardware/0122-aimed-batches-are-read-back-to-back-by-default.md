# ADR 0122: aimed batches are read back to back by default

- Status: proposed
- Date: 2026-12-14
- Category: hardware

Turns on by default what ADR 0121 added as `acq.flow`, after the run on the unit that ADR 0010 asks for.

## Context

ADR 0121 lets the views the lock holds to one batch a step, where the read bounds a batch, read their batches back to
back, each armed right after the read before and aimed at the step its own read makes. On the DHO924S (RAM builds,
perf configuration, `bench/gate.py` with the flicker meter, Auto sweep unless named):

- 2026-12-11, ADR 0121's heads, the switch set by hand, three runs a view: 4 ch 10 us/div 884 to 895 records a second
  in five sessions against 752 to 763 off and the fork's 887, late 0; 1 ch 100 us/div 480 to 483 (444), 1 ch 10 us/div
  1,625 to 1,633 (1,561 to 1,568), 1 ch 1 us/div 8,608 to 8,695 (8,313 to 8,382); STOP and Single at 4 ch 10 us/div
  and 1 ch 10 us/div as off; 60 s at 1 kHz, 1 kpts, 10 us/div kept every record, without a stray trace.
- 2026-12-11, 20:12-21:29, this record's first head (427d4bf5a) against main without it in one session (over WLAN, no
  screenshots), the 18 parity views, 3 to 9 runs a build: 4 ch 10 us/div 885 against 757 (0.998 of the fork); 1 ch 50
  ns/div 0.937 of main in two pairs (-5.1 %, -7.7 %); 1 ch 5 ns/div 0.902 (that view scatters up to 18 % within a
  session, not counted); 1 ch 200 ns/div, 4 ch 5 ns/div and 4 ch 200 ns/div 0.989 to 0.994; every other view 0.995 or
  above. The flicker reference view (5 us/div, 70 k, minimum persistence) passes in neither build: Dots On SD 21.6 %
  against 52.3 %, Dots Auto SD 25.0 % against 7.5 %; with the switch the largest picture is twice the median (two
  batches in one picture, as ADR 0121 says).
- 2026-12-14, 17:06-18:50, over Ethernet, the build of this record's first head (427d4bf5a on main f4970c7e9, the
  same switch as later heads, read through `!FLOW_OFF`), `acq.flow` on and `acq.flow = off` in one session:
  - Auto sweep, three runs a view: 4 ch 10 us/div 886 to 892 against 758 to 765, 1 ch 10 us/div 1,626 to 1,627
    against 1,570 to 1,573, 1 ch 100 us/div 479 to 482 against 442 to 445, 1 ch 1 us/div 8,664 to 8,684 against
    8,301 to 8,390, 4 ch 1 us/div 4,489 to 4,494 against 4,485 to 4,506; late 0 but one run of 0.26 %.
  - Normal sweep, two runs a view: 4 ch 10 us/div 849 to 851 against 765 to 767, 1 ch 100 us/div 466 to 467 against
    426 to 444, 1 ch 1 us/div 8,563 against 8,314 to 8,329, 1 ch 10 us/div and 4 ch 1 us/div within 0.5 %.
  - The short records, on / off / off / on, three runs each: 1 ch 50 ns/div 1.008 of off, 1 ch 5 ns/div 1.060,
    1 ch 200 ns/div 1.022, 4 ch 5 ns/div 1.003, 4 ch 200 ns/div 1.008; late 0 but one run of 0.26 % in each state.
    At 1 ch 50 ns/div and 1 ch 5 ns/div the switch does nothing: their records are not compressed and the lock is off
    there in both states ("the workers bound it", logged), so `flows` is false (ADR 0121). The same build reads up
    to 8 % apart from one start of oos-ui to the next at these views (1 ch 5 ns/div on +3.6 % and +7.9 % over off
    in the two pairs, 1 ch 50 ns/div -2.7 % and +3.9 %): that is the resolution of these ratios, which show no
    effect of the switch, not a gain. The loss at 1 ch 50 ns/div between the two builds of 2026-12-11 is not
    explained.
  - The reference view, each 20 s: Dots On SD 49.4 % on against 47.9 % off; Dots Auto SD 25.1 % on (median 57, the
    largest 114) against 6.2 % off (min/median 0.69), 1,998 against 1,861 records a second. Fails in both states.
    Dots Auto is the display's default (`:DISPlay:TYPE` AUTO after `*RST`); at minimum persistence some of its
    pictures are twice as dense as the others.
  - STOP and Single, STOP with a time-base change sent with it, STOP without a signal in the Auto and the Normal
    sweep (the record, its views read again at 5 us/div and with an offset), each as with the switch off; 50 STOP
    and RUN in a row at 4 ch 10 us/div and 1 ch 10 us/div with the pipeline counts adding up; 60 s at 1 kHz, 1 kpts,
    10 us/div, 60,227 of 60,227 records used.
  - All 18 views with the switch on: 16 at or above the fork's records a second; 4 ch 10 us/div 879 to 884 (0.995),
    4 ch 1 us/div Peak 0.962 (its draw route; 1.007 of the main run of 2026-12-11). No main run in that session.

On a DHO804 (the co-maintainer's run at ADR 0121's head before the review, three runs a view in one session): 4 ch
10 us/div 812 against 689 off (the fork 879), 1 ch 10 us/div +3.7 %, 1 ch 1 us/div +4.6 %, but 4 ch 1 us/div -2.1 %
and 4 ch 1 us/div Peak -2.8 %, above that session's spread of 1.5 %.

## Decision

`acq.flow` is on by default. `acq.flow = off` in `/oos/system.conf`, or `OOS_FLOW=0` for oos-ui alone, is the way
back to ADR 0115's held fill and to batches of the live compression armed after the one before was fed.

## Consequences

- The pictures of those views hold one batch or two (24 or 48 records at 4 ch 10 us/div) and come a quarter of a step
  later on the mean (ADR 0121). In the flicker reference view in Dots Auto, the display's default, that raises the
  SD of the records a picture from 6.2 % to 25.1 %, the largest picture twice the median: at minimum persistence
  some pictures hold two batches and are twice as dense as the others. In return that view reads 7 % more records a
  second, and 4 ch 10 us/div some 17 % more. The owner decided on 14 December 2026 to accept this trade for the
  default; `acq.flow = off` in `/oos/system.conf` (or `OOS_FLOW=0`) is the way back to even pictures. The changelog
  entry names the trade.
- A STOP published with new settings in the same pass as a batch of the live compression armed ahead loses the raw
  final frame and the views read again after it (ADR 0121, held by a host test; on the unit a STOP and a time-base
  change sent together gave the pictures of the switch off). In the Normal sweep no batch of the live compression is
  armed ahead, so a STOP there keeps its record as with the switch off.
- Not yet run on the unit: the 18 views in the Normal sweep, and all 18 views on and off in one session over
  Ethernet. The reading of the switch by `policy::Switch::unless` (the final head) ran on the unit only in the short
  check named in the pull request.
- The DHO804's small losses at 4 ch 1 us/div and Peak, where the workers and not the read bound a batch, are not seen
  on the DHO924S; a unit whose views read fewer records or show late pictures with the switch is a reason to look
  again.

## References

- [ADR 0121](0121-aimed-batches-can-be-read-back-to-back-each-armed-right-after-the-read-before.md),
  [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md),
  [ADR 0115](../code/0115-the-locked-cadence-stays-on-for-a-view-only-where-it-reads-as-many-records-as-the-free-run.md)
- `ui/src/board/dho/hw/plan.rs` (`flow_on`, `FLOW_ON`, `FLOW_OFF`), `ui/src/board/policy.rs` (`Switch::unless`)
