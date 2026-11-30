# Draw pipeline: measured basis, current thinking and migration

The plan behind [ADR 0088](adr/code/0088-acquisition-and-drawing-follow-one-plan-per-screen-step-and-draw-a-record-from-one-pass-over-its-codes.md)
(one plan per screen step, one pass over the codes, the data layout). The record fixes the principles. Everything
here is current thinking: a step may change it, and this page changes with it.

## Measured basis

A DHO804 with the stock FPGA image, Normal mode, 1 MHz square, measurements cleared, 2026-11-29. CPU time of one
record on one A53, from counters around each stage of a worker (thread CPU clock), in microseconds. Decode counts per
decoded record; merge is spread over the records of its hand-overs.

| View | Decode | Refine | Deposit | Record | Merge a record |
|---|---:|---:|---:|---:|---:|
| 1 channel, Dots, 200 ns/div | 11.6 | 25.8 | 151 | 205 | 15 |
| 1 channel, Dots, 1 us/div | 48 | 39 | 751 | 858 | 44 |
| 1 channel, Dots, 10 us/div | 448 | 164 | 3,689 | 4,368 | 245 |
| 4 channels, Dots, 1 us/div | 83 | 34 | 978 | 1,122 | 173 (6.0 ms a hand-over) |
| 4 channels, Dots, 10 us/div | 1,628 | 135 | 6,820 | 8,674 | 1,194 |
| 1 channel, lines, 200 ns/div | | | 258 | 310 | |
| 1 channel, lines, 1 us/div | | | 881 | 988 | |
| 4 channels, lines, 1 us/div | | | 4,775 | 5,042 | 2,409 (3.0 ms a hand-over) |

- The deposit is 74 to 95 % of a record's CPU time; at 4 channels the merge adds up to as much again.
- The decode is 5 to 25 %. CPU time is 75 to 95 % of wall time.
- The share of pictures that show no new frame varies from 0 to 20 % between runs of the same view.

## Benchmark plan

Blind time is the fraction of wall time in which a trigger-qualified signal event cannot become an accepted record.
An accepted record is one admitted by acquisition, whether or not it is later drawn. For a fixed record span, measure
`1 - accepted_records * record_span / wall_time`, with record span and wall time in seconds over the same observation
interval. This coverage estimate assumes non-overlapping accepted record spans. Where the image reports offered and
accepted trigger counters, use `1 - accepted_triggers / offered_triggers` over that interval and state that method.
A run with no offered triggers has no counter-based result. Report the method, interval, counts and record span so
the result can be checked; stage CPU time and drawn frames alone do not measure blind time.

The minimum cells are CH1 in Vectors at 200 ns/div, 1 us/div and 10 us/div; CH1/2/4 enabled in Vectors at 1 us/div;
and one slow time base, with its exact time base and enabled channels recorded. For every cell record the input,
V/div, time base, acquisition mode and trigger source, plus the build and FPGA image used. Compare before and after
on the same unit, with the same input and settings, on one boot. Keep both results and their evidence with the
baseline here; results from different boots do not satisfy this baseline rule.

## Benchmark status

The stage CPU figures above are the measured basis, not blind-time baselines. No blind-time results are recorded yet.
`tools/device-bench.py` has no blind-time field. Reporting it in the bench is a follow-up to this documentation-only
change; that follow-up must record the required cells and paired baselines here before claiming an improvement.

## Hardware figures of the DHO800/DHO900

- Not yet verified on hardware, from the SoC's documentation: 64-byte lines, 32 KiB L1 data cache per core, 512 KiB
  L2 shared by the four A53s, 1 MiB L2 shared by the two A72s, 128-bit vectors.
- Verified on the unit (DHO804): the kernel's sysfs reports no cache sizes and lists the L2 of both
  clusters as shared by all six cores. So sysfs cannot confirm the figures above, and the board's profile
  (ADR 0088, rule 9) states them itself.
- Assumed, for a family without figures: 64-byte lines, 32 KiB L1 data, 256 KiB L2 per cluster, 128-bit vectors.

## Current thinking

**Splitting the work.** A picture channel of 970 x 448 16-bit pixels is 849 KiB; four channels 3.3 MiB. A worker's
L2 share is 512 KiB / 4 = 128 KiB. Options measured on paper, for one record and channel:

| Model | Written at random | Kept |
|---|---|---|
| Today: full picture per worker | up to every line | 3.3 MiB per worker, four copies |
| Full-width difference planes per worker, records claimed whole | 2 entries x 970 columns = 121 KiB | 3.3 MiB per worker |
| Bands of 243 columns per worker, column-major | 2 entries x 243 columns = 30.4 KiB | 213 KiB a channel per worker, one picture in all |
| Records claimed whole, summaries stored and handed to band owners | per-record summary, 970 x 4 x 2 x 2 bytes = 15 KiB | about 15 MiB per 1000-record batch |

The bands fit the L1 data cache per record and channel and keep one picture. They change claiming: refine is
claimed per record by any worker, then each worker draws its columns of every refined record, a contiguous range of
samples. Per-column sums (count, sum, sum of squares) would be about 78 KiB per record; sums per record and channel
are 24 bytes.

**Lines and Dots.** Lines as two difference entries a column per record, prefix-summed once a step; c records over a
pixel give `min(pixel + 24 c, 65535)`, equal to c saturating adds because every add is positive. `i16` entries bound
a step's grant at 32,767 records. Dots as a separate `u16` plane with saturating adds; a band's Dots stay within the
L1 data cache while a column's samples span at most about 32 rows.

**Plan and fill.** The planner gives a deadline and a grant; the board's fill wait is the deadline minus the measured
read and the measured draw of the grant. ADR 0081's rules as they are today: a batch planned with at most
`FRAME0_CHECK_MAX_FRAMES` records arms as planned, a longer one at most the grant and not fewer than that plus one; the
thread waits for lent buffers at most 200 ms (`ADMIT_WAIT_US`). First grant of a new view: the last view's cost per
sample times the new record length, or `FRAME0_CHECK_MAX_FRAMES` + 1 without a measure.

**Exactness.** Dense means `x_per_sample` at most 0.5, the literal in `drawpipe.rs` today. Statistic sums are exact
while the decode is one affine map per channel and record. Time measurements keep a volts pass over the shown record
on demand. The trigger refine decodes its window and falls back to the whole record when the window has no edge.

**Counters.** Timed per claim and per band pass, not per record: a thread CPU clock read is a system call, and
records arrive at 8,000 a second and more. Tails from histograms with four buckets a power of two.

## Migration

"Unchanged" means `tools/compare-base.sh` finds pictures, stored files, remote answers, register sequences and the
live run equal. Sizes are rough production lines.

| Step | What | Compare | Proof for a change | Removes | Size |
|---|---|---|---|---|---|
| 1 | Counters per stage, loss by named cause, kept and blank pictures, latency | changed: new remote entries | SCPI reference tests; acquired = drawn + causes | the unnamed parts of `dropped` | 300 |
| 2 | Step begin, planner, deadline; the board derives its fill | changed: timing | fill test on the simulated unit with injected times | the fixed fill wait | 250 |
| 3 | Grant per step from the measured draw time | changed: batch sizes | grant within the deadline; records per second on a unit not lower | the 33 ms grant | 150 |
| 4 | Whole batches, window hold, view-change clear | changed: when the newest frame shows | a batch in one picture; an idle step keeps it; latency counted | nothing: the newest frame's route stays | 200 |
| 5 | Column pass over codes, lines from it | unchanged | | the decode for dense lines, two gates | 400 |
| 6 | Dots from the same pass | unchanged | | the decode for dense Dots, the Dots gate | 150 |
| 7 | Lines as differences, one fold a step | unchanged in pictures | one step's fold equals the per-record adds | the fold per hand-over | 250 |
| 8 | Work split by bands | unchanged | live run equal; unit counters | full pictures per worker | 400 |
| 9 | Statistic measurements from integer sums | changed: rounding | within the stated bound against the float way | the measurement folds and their gate | 200 |
| 10 | Zoom and Average from the codes | Average changed: rounding | within the stated bound | their decode, the zoom gate | 250 |

## Open questions

- How a record covering only part of the screen balances across bands.
- Whether lines and Dots share one plane once the Dots bound is measured.
- Margins of the deadline, and how fast the measured draw time follows a changed signal.
- The counter formats over SCPI and the web page.
