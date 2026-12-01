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

Acquisition blind time is the fraction of wall time not covered by acquired records, including records that are
later dropped before drawing. For fixed, non-overlapping record spans, estimate it as `1 - acq_s * record_span`.
This differs from the displayed-record blind time in [First Steps](../wiki/First-Steps.md#waveforms-a-second): the
screen's coverage uses records that reach the screen (`used_s`), so dropped records reduce that coverage too.
Report both estimates together; neither is a direct count of missed trigger-qualified events.

Take record span in seconds from the acquired sample count divided by the acquisition sample rate, not from the
screen width. The bench already records these as `mdep` and `srate`; use their applied values for each view and keep
them fixed during the observation interval. For example, 100 kpts at 2.5 MSa/s spans 40 ms, while the screen
spans 20 ms at 2 ms/div. Report the interval, acquired and shown counts, sample count and sample rate so the
arithmetic can be checked. Stage CPU time and pictures a second alone do not measure either blind-time estimate.

Reuse the existing `tools/device-bench.py` views: `1ch-200ns`, `1ch-1us`, `1ch-10us`, `2ch-1us`, `4ch-1us`, and
`1ch-100us` or `1ch-1ms` as the slow cell. These cover 1, 2 and 4 channels. Use each view exactly as the bench
defines it, including its signal, sweep, channel set and the Dots display default after each `*RST`. The input is
a 100 kHz square of 0 to 3.3 V on CH1, with 1 V/div on CH1, Normal acquisition and CH1 edge trigger. Record the
build and FPGA image used, and any departure from those settings.
The [waveform performance procedure](device-testing.md#waveform-performance) defines the setup and observation.

For blind-time improvement claims, compare before and after on the same unit, with the same input and settings,
on one boot, and keep both results and their evidence here. This paired rule applies only to these blind-time
estimates. The other benchmark fields and release regression checks continue to use the recorded board baselines
in `tools/bench/`, as described in the waveform performance procedure; those may come from an earlier boot.

## Benchmark status

The stage CPU figures above are the measured basis, not blind-time baselines. No blind-time results are recorded yet.
`tools/device-bench.py` already measures `acq_s` and `used_s` and records sample count and rate. Adding the two coverage
estimates needs arithmetic over those values, not a new hardware measurement. Reporting that arithmetic in the bench
is a follow-up to this documentation-only change; it must record the required cells and paired baselines here before
claiming an improvement.

Dense-gain versus sparse-regression numbers on the stock FPGA image are still to come: main versus a candidate PR
with `tools/device-bench.py`. Fork parity is to be measured with `tools/device-bench.py`, using the
yottabytesolutions/oos v0.2.2 baseline pinned in the [proposed parity gate](#proposed-parity-gate) and the tool's
`fork` views. No parity pass is claimed. The proposed rules are not yet verified on hardware.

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

The existing migration below stays as the basis for discussion. The proposed stock-first series later on this page
reorders and splits its steps; it does not mark them implemented or approved.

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

## Proposed stock-first migration, 2026-12-01

This proposal accompanies the review amendment to ADR 0088 and
[ADR 0098](adr/code/0098-every-draw-adapter-shares-one-batch-contract.md). Reach parity on the stock FPGA image first,
while keeping the host pipeline ready for faster acquisition images later. No ADR is superseded by this review;
ADR 0088 would supersede ADR 0081 only on acceptance. ADR 0074's board/HAL/UI boundaries, ADR 0083's portable
references, libc-only code and GPU isolation stay.
Deep retention, raster and PS follow stock parity and separate hardware qualification. Deep retention requires
explicit intent selected before capture under this proposal. Reserve and charge the full retained allocation before
production; reject capture admission if that reservation cannot be met. Later reader demand may use only already
retained data and cannot induce a deeper capture or pin unreserved transport storage. Whether to adopt this
capture-time intent remains a question for dekajoule.

### Proposed parity gate

This gate is a proposal for dekajoule. The bench currently runs for release preparation and on request, as stated in
[device-testing.md](device-testing.md#waveform-performance); adopting a gate for each migration PR would change
that procedure.

Use [tools/device-bench.py](../tools/device-bench.py) and its `fork` views for
[yottabytesolutions/oos v0.2.2](https://github.com/yottabytesolutions/oos/releases/tag/v0.2.2), main and the candidate PR
on the stock FPGA image. The fork baseline is commit `18d3163843b2ad55dfa60cea4fae16701accacc8`; verify its release
assets against that release's `SHA256SUMS`. Use `--views fork --runs 3`, keeping the tool's setup, settings, settling
and observation windows. The view list and setup are defined in that tool. Record the build and FPGA image used
with each result. The `fork` view set identifies the comparison's views, not a moving release selector.

If adopted, each migration PR would record a reviewed non-regression checkpoint against the preceding step and the
unchanged full stock-exit evaluation. The checkpoint would name its evidence and remaining failures without waiving
or redefining the final exit. Both reports would be required for every step; missing evidence would fail evaluation.

The proposed stock-phase exit requires acquired/shown/pictures candidate/fork ratios >=1.0 and step/render-time
ratios <=1.0 in every `fork` view. For blind time, use the [benchmark plan](#benchmark-plan) above, added by
[PR #734](https://github.com/dekajoule/oos/pull/734): report its two estimates together and use its one-boot pair
requirement for improvement claims. The stage CPU measurements above do not establish parity or blind time.

### PR series and per-step exit evidence

Each item is a proposed PR topic; split further when required to keep review bounded. If the gate is adopted, each
would require both reports: the checkpoint and full stock-exit evaluation above, with no changed thresholds. No item
would be a stock-phase exit until all `fork` views pass the full evaluation.

- **0: Observations and board-declared service profiles.** Exit evidence: Full-path CPU/wall tails include intake and
  helper CPU; conservation includes opening/closing in-flight inventory and unknown faults.
- **1a: Stock prearm fix under ADR 0081 as written.** Exit evidence: The refreshed grant reaches legal prearm
  geometry; preserve validity and the already armed geometry; explain sparse validity omissions.
- **1b: Stock LE16 intake/refine.** Exit evidence: Exact decode/refine against the reference; source/read cadence and
  payload service measured, including 10 us/div.
- **1c: Stock slow-fill timing.** Exit evidence: Injected-time fill tests and measured source timing, including the 1
  ms/div cell; no timing claim inferred from worker cost.
- **2a: CH1 batched-dense baseline.** Exit evidence: Exact pictures and one newest drawing credit; measure CH1 dense
  service and keep multichannel rollout gated pending sparse-service evidence.
- **2b: Exact native sparse service.** Exit evidence: Interpolation, phase, trigger refinement, weights and pixels
  equal the portable reference; prove sparse multichannel service separately from dense gains.
- **3a: Bounded reservations and distinct ownership lifetimes.** Exit evidence: Full pools, delayed readers/device
  output and failed release prove no early reuse; retained allocations stay charged and teardown failure blocks START.
- **3b: Whole-path grants from one ledger.** Exit evidence: Source through presentation fits declared capacity;
  reservations keep original targets across steps; overload preserves control, retirement and useful
  analysis/presentation progress.
- **3c: Whole-batch hold/clear in the step plan; remove the early-newest workaround.** Exit evidence: Delay each
  record/channel/chunk and newest record; publish once after the barrier, hold a same-view picture, clear on mapping
  change; Single/stopped use the same API.
- **4: Shared column pass over codes; retire replaced dense decode/gates.** Exit evidence: Reference equality for
  representation geometry and exact pictures; consumers share capture, calibration and refinement provenance.
- **5: Dirty fold replaces the interim accumulator.** Exit evidence: Fold equals per-record adds, with worst-case
  dirty/noisy service and bounded scratch; remove the interim fold/accumulator.
- **6: Bands replace full pictures per worker.** Exit evidence: Exact pictures and live-run comparison; worst-case
  cache, scratch, queues and active-view bounds hold; memory does not grow with workers.
- **7: Dots on the shared representation, before removing old Dots maps.** Exit evidence: Noisy and worst-case dirty
  Dots equal the portable reference, including weights; prove bounds before deleting the old maps.
- **8: Statistics from the shared representation.** Exit evidence: Exact affine statistics; name and prove any
  permitted numeric bound without excusing a changed trace; remove replaced folds/gates.
- **9: Zoom from codes.** Exit evidence: Preserve required zoom geometry and exact pictures on the same immutable
  capture; remove replaced decode/gate.
- **10: Average from codes.** Exit evidence: Prove Average order and required semantics; name any rounding change with
  its proof; remove replaced decode only after acceptance.

Every step removes what it replaces and declares `Behaviour: unchanged` with an equal `tools/compare-base.sh`, or
names changed timing, pictures, rounding or register sequences and their proof. Deterministic host tests use injected
time and events. Unit acceptance measures the complete path; a worker-only gain cannot pass a source-service cell.

The shared scheduler executes on the acquisition thread through the injected interface; board policy alone sets
legal arm counts. Stop/read/rearm and continuous sources declare their successor-admission and credit-return policy
once in their adapter plan. The same ledger reserves source intake, owned storage, representation, helper/worker CPU,
analysis contention, handover, merge and presentation. It preserves admitted acquisitions to commit or a named
exclusion. Safety/control/cancellation/ownership return always progress; discretionary priority is acquisition,
analysis, remote snapshots, then new-content presentation, with reserved useful analysis/presentation progress.
Approval of this priority and the stock-first series/exit remains part of the proposal review.

## Open questions

- How a record covering only part of the screen balances across bands.
- Whether lines and Dots share one plane once the Dots bound is measured.
- Margins of the deadline, and how fast the measured draw time follows a changed signal.
- The counter formats over SCPI and the web page.
