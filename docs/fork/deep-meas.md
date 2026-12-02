# Mean-type measurements of deep records from raw samples

On by default since the unit test of 2026-11-15 (below); `meas.deep_raw = off` in /oos/system.conf, or
`OOS_DEEP_RAW=0` for oos-ui alone, turns it off.

## Problem

A record above 1 M points is read for the screen through the FPGA compression (`hw::batch_plan`: the whole record
to ~625 k min/max points) unless the screen is a small part of it. Since `fix/envelope-stats` the measurements of such
a record leave out what pairs cannot give: Mean, RMS, AC RMS, Std dev, Area and the cycle variants show NaN
(`framestats::needs_samples`).

## Design

- The UI publishes `Shared::deep_raw` (`deepmeas::want`): on, Normal acquisition, and a shown measurement or the
  software DVM needs samples. `every` in Single.
- After a compressed deep batch (`deep_raw_settings`: compression on, no window, record above 1 M, Normal, no LA) the
  acquisition thread reads the screen window of the newest frame once more, raw (`seq::read_raw_again` with a window),
  before the next arm, as the live compression's raw newest frame does. Window: `screen_window`'s rule (screen and a
  quarter screen each side, at least 4096 points, the trigger point inside), or the whole record when that reaches
  past its end, else the screen with narrower margins, down to 4096 points (`board::policy::deep::narrow_margin`,
  "Two lanes at 10 M" below); at most `board::policy::deep::MAX_BYTES` = 24 MiB for all channels (12 M points of one
  channel). The C2H path splits it into reads of at most 4 MiB.
- Rate: once per `board::policy::deep::PERIOD` = 1 s while running; every batch in Single.
- The raw frame replaces the newest frame of its batch, so its record is an ordinary raw record: measurements,
  cursors, FFT, decode and history get samples. The picture of that record goes through the record path like the
  pair records (same style).
- While raw deep reads come (`deepmeas::hold`: running, not Single, a pair record whose window fits the budget by
  `deepmeas::fits`, the plan's rule counted on the frame's channels, which are the lanes acquired) the UI
  does not measure the pair records in between. Every value shown belongs to one raw record, at most about 1 s old,
  and the Measure statistics count each raw record once. Max, Min and Pk-pk then update once a second instead of per
  record.
- The raw record measured is the newest raw one of the UI step, not the newest record: at 2 ms/div and up (10 M) a
  batch is one frame, so the next pair frame is often queued behind the raw one. The UI drew the raw frame on the fast
  path (or replaced it as the record) and the value stayed at the last raw record's for good (unit round 5). A raw
  record that comes while the background worker is busy waits for it (`MeasBackground::pending`); Clear drops it with
  the record it belongs to.
- Off, in Peak (the memory holds peak pairs), above the budget, or with the deep screen-window read (short time base,
  already raw): as before.

## What STOP shows

Since `fix/stop-exact` (docs/fork/stop-exact.md): STOP holds the acquisition thread, which reads the newest frame of
its last batch raw when the record shown is of pairs; that frame becomes the record on screen, so the measurements
belong to it. Arming ahead (`acq.prearm`, on by default) leaves such batches out, so the replay works there too.

The views after the STOP are read again from the stored record; zoomed out on a deep record that read is of pairs
again. It is drawn, while the raw frame of the STOP stays the record measured, so Mean, RMS, Std dev and AC RMS keep
their values and the statistics count nothing more (docs/fork/stop-exact.md, "Views after the STOP").

## Constants

| constant | where | value |
|---|---|---|
| `PERIOD` | `ui/src/board/policy/deep.rs` | 1 s |
| `MAX_BYTES` | `ui/src/board/policy/deep.rs` | 24 MiB |
| window rule | `hw::window_below` | screen + 2 x max(screen / 4, 4096), trigger point +-4096 |
| narrower window | `board::policy::deep::narrow_margin` | screen + 2 x what the budget leaves (at least 4096) |

## Evidence

| claim | level |
|---|---|
| a frame of the ring can be played again after a batch read | unit for the LA read and the segment stamp plays; the compressed-then-raw replay of the live compression is host only (compress.md step 2) |
| a raw window read of a deep record (screen_window) | unit, existing deep-memory path |
| replay of a deep frame with a window after a compressed read | not shown |
| cost: about 0.1 s of read per second at 10 M, 1 channel | estimate from the PCIe rate, not measured |

## Host tests

- `ui/src/deepmeas.rs`: opt-in parsing, `want` (Max alone needs nothing, Single sets `every`, Peak and channel off
  refuse, the software DVM asks), `hold` (only running, not Single, pair records of deep frames within the budget),
  budget and rate.
- `ui/src/board/dho/hw/tests.rs` `deep_raw_window_for_the_measurements`: 10 M at 1 ms/div: window holds screen and trigger
  point, within 24 MiB, decodes to a raw frame with the right trigger point; 2 channels at 10 M within 24 MiB; none
  for 25 M at 2 ms/div, the short-time-base window read, 1 M, Peak.
- `ui/src/board/dho/hw/tests.rs` `deep_raw_window_for_two_lanes_and_the_hold_agrees_with_the_plan`: a window that
  holds screen and trigger point within 24 MiB for CH1, CH2, CH1+CH2 and CH3+CH4 at 10 M and 1 ms/div; and
  `deepmeas::fits` equal to whether the plan reads a window, for one to four channels, 200 us/div to 10 ms/div, 10 to
  125 M.
- `ui/src/board/dho/hw/tests.rs` `deep_record_of_two_lanes_gives_vavg_from_the_raw_window`: CH1+CH2 at 10 M and
  1 ms/div, Vavg on CH2, decoded from the plan's reads: pair frame, raw window (Vavg its level), pair frame (kept).
  Both fail without the narrower margins.
- `ui/src/ui.rs` `deep_raw_records_carry_the_measurements_between_pair_records`: nothing on pairs before the first
  raw record, the raw record's Mean, then three pair records keep it and are not counted in the statistics; off: pair
  records measured with Mean NaN. Mutation check: without the hold the test fails.
- `ui/src/ui.rs` `live_raw_deep_records_are_measured_while_the_worker_is_busy`: at 1, 2 and 5 ms/div, a new value
  each round, the worker busy when the raw record comes, pair records after it (at 2 and 5 ms/div one already queued
  behind it in the same step). Fails without `MeasBackground::pending` (Mean NaN) and without the step's raw record
  (NaN at 2 ms/div).
- `ui/src/ui.rs` `clear_drops_the_record_waiting_for_the_worker`: a raw deep record waits for the busy worker, Clear,
  a shallow record is measured, a pair record after it keeps that record's Mean, not the one cleared away.

## On-unit verification

Probe on the 1 kHz compensation output, CH1, 1 V/div. Baseline first without the key.

1. 10 M depth, 1 ms/div (10 periods on screen), Auto trigger. Measure Vavg, Vrms, Std dev,
   Vmax. Without `meas.deep_raw`: Vavg/Vrms/Std dev show NaN ("----"). Note wfm/s and `:SYSTem:STATe?` (acquired/s).
2. `meas.deep_raw = on`, restart oos-ui. Within about 1 s Vavg, Vrms and Std dev show values; Vavg about half the
   square's amplitude plus its low level, Vrms consistent with a 50 % square. Compare with the same measurements at
   1 M depth (raw records, no compression): within 1 %.
3. Rate: acquired/s against step 1; at most about 10 % lower. `top -H -d 1`: oos-ui CPU, the measure thread on the
   little cores. /tmp/oos-ui.log: no `raw read of the deep window` errors.
4. The raw record is the same acquisition: Single at 10 M, then the record shown (`:WAV:DATA?` RAW over the screen)
   against its Vavg: equal. A slow edge on screen must sit at the same place in the raw record as in the pair picture
   before it (no shift of the window: trigger point check).
5. Budget: 1 channel at 25 M and 2 ms/div (a 25 M point screen): mean-type stay NaN, Max/Min update per record, no
   raw reads in the log. 2 channels at 10 M and 1 ms/div: values, from windows of about 6.3 M points.
6. STOP while running at 10 M: see docs/fork/stop-exact.md step 3 (with the views after the STOP); then RUN again.
7. Peak mode, roll, zoom: no raw deep reads (log), as before.

Record the results here.

## Result on the DHO924S (2026-11-15)

1 kHz, 2 Vpp sine from the generator on CH1, 1 V/div, VRMS on the measurement list.

- Values: 10, 25, 50, 100 and 125 M at 200 us/div all give 0.711 Vrms (`deep_memory` in tools/device-test.py, three
  runs), as at depth Auto. Max and Pk-pk come from the pairs before the first raw record.
- Found and fixed on the way:
  - The first record after a change of settings, in a batch of one frame (deep records), could be the older memory
    of the settings before: the whole screen window of a 10 M record was the 4 Vpp of the depth-Auto records before
    it (twice the RMS). `hw.rs` leaves that one record out (never two in a row; not in SINGLE or hardware average).
  - While the worker measured a raw window (more than 262 k points) the row showed "not available" for that time,
    once a raw read: the last value now stays until the new one is there.
- Rate: a raw read costs about 3 % of the records per MiB read once a second. The period grows with the window
  (`board::policy::deep::period`: 1 s per 2 MiB), so the cost stays near 5 %:

  | channels | depth, time base | records/s off / on | fps off / on |
  |---|---|---|---|
  | 1 | 10 M, 1 ms/div | 4.85 / 4.59 | 27.5 / 26.2 |
  | 1 | 10 M, 200 us/div | 3.82 / 3.65 | 29.1 / 28.5 |
  | 2 | 10 M, 200 us/div | 4.65 / 4.59 | 29.7 / 29.0 |

- Budget: windows above `MAX_BYTES` (1 channel at 25 M and 1 ms/div, 2 channels at 10 M and 1 ms/div) keep the
  pair measurement: mean-type not available, no raw reads, the rate unchanged. Both get a window with narrower
  margins since then (next section).

## Two lanes at 10 M (narrower margins)

At 10 M and 1 ms/div two lanes (two channels on, or one with the trigger source on another channel) record at
625 MSa/s: the screen is 6.25 M points, with quarter-screen margins 9.4 M points, x 2 lanes x 2 bytes = 37.5 MB, above
`MAX_BYTES`. No raw read was planned and Vavg showed `----` (verified on the DHO924S 2026-11-15, the budget line
above; verified on a DHO804 in the fork, 2026-11-14, with CH2 alone and the trigger on CH1).

`deep_raw_settings` now narrows the margins when the quarter-screen ones do not fit: what `MAX_BYTES` leaves beyond
the screen, at least 4096 points each side (`board::policy::deep::narrow_margin`). Two lanes at 10 M and 1 ms/div read
about 6.3 M points, 25 MB; three and four channels about 3.1 M points. One channel at 25 to 125 M and 1 ms/div (a
12.5 M point screen) reads a window of about 12.58 M points. A window near 24 MiB is read once in 12 s
(`board::policy::deep::period`), so the values update that often. The fix comes from the fork, where it was verified
on a DHO804 (2026-11-14); on OOS it ran on the host only, not yet on the DHO924S.

The UI's estimate (`deepmeas::fits`, behind `hold`) follows the same rule. It counts the channels of the frame, which
are the lanes acquired, the trigger source among them; a test keeps it equal to the plan. The fork publishes the
plan's answer from the acquisition thread instead (`Shared::deep_ok`); OOS does not need that while the two agree.
The fork's later change to always read the screen with 4096 points each side (cheaper reads: DMA 106 to 52 ms,
measurement 1157 to 58 ms at 10 M, one channel, verified on a DHO804 in the fork) is not taken over.

## Risks

- Replay of a deep frame after a compressed read is not shown on the unit (step 4 decides); a wrong window would put
  the measurement on the wrong samples.
- A 12 M-point raw frame is copied once into `Shared::frame` (48 MB) and run through `to_record` and the measurement
  threads: about once a second; the measurement of 12 M samples on the little cores may take longer than the period,
  then results come less often.
