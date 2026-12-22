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
`tools/device-bench.py` reports both coverage estimates as `acq_blind` and `shown_blind` for each run, from `acq_s` and
`used_s` and the sample count and rate applied at the start and the end of the interval, together with the interval,
the acquired and shown counts, the three pipeline readings and the link figures (see the
[waveform performance procedure](device-testing.md#waveform-performance)). That is the arithmetic, tested on the
host; it has not run on a unit, so no blind-time baseline is recorded and nothing is claimed. The recording of the
required cells and paired baselines in this page is still to do before an improvement is claimed.

The dense and sparse `fork` views on the stock image, main against the candidate, remain to be measured with
`tools/device-bench.py`. Fork parity is to be measured with `tools/device-bench.py`, using the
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
pixel give `min(pixel + 24 c, 65535)`, equal to c saturating adds because every add is positive. The fold needs the
running sum of one pixel below 65,536: weighted entries of 24 (`diff_span`, `fold_packed_bands`, which leaves that to
its caller) hold 2,730 records over one pixel in a step. Unit counts with the weight applied in the fold
(`RecordBand`) hold a step's grant of 32,767 records (`MAX_DIFFERENCE_RECORDS`); 32,767 is a planning figure for the
grant, not a bound of the weighted entries ([the cost note](fork/draw-column-pass-cost.md)). Dots as a separate `u16`
plane with saturating adds; a band's Dots stay within the L1 data cache while a column's samples span at most about 32
rows.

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
reorders and splits its steps. The status table below tracks that series on main.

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
while keeping the host pipeline ready for faster acquisition images later. ADR 0088 and ADR 0098 are now accepted.
ADR 0088 supersedes ADR 0081. ADR 0074's board/HAL/UI boundaries, ADR 0083's portable
references, libc-only code and GPU isolation stay.
Deep retention, raster and PS follow stock parity and separate hardware qualification. Deep retention requires
explicit intent selected before capture under this proposal. Reserve and charge the full retained allocation before
production; reject capture admission if that reservation cannot be met. Later reader demand may use only already
retained data and cannot induce a deeper capture or pin unreserved transport storage. Whether to adopt this
capture-time intent remains a question for the maintainer.

### Proposed parity gate

This gate is a proposal for the maintainer. The bench currently runs for release preparation and on request, as stated
in [device-testing.md](device-testing.md#waveform-performance); adopting a gate for each migration PR would change
that procedure.

Use [tools/device-bench.py](../tools/device-bench.py) and its `fork` views for
[yottabytesolutions/oos v0.2.2](https://github.com/yottabytesolutions/oos/releases/tag/v0.2.2),
main and the candidate PR on the stock FPGA image. The fork baseline is commit
`18d3163843b2ad55dfa60cea4fae16701accacc8`; verify its release assets against that release's `SHA256SUMS`.
Use `--views fork --runs 3`, keeping the tool's setup, settings, settling
and observation windows. The view list and setup are defined in that tool. Record the build and FPGA image used
with each result. The `fork` view set identifies the comparison's views, not a moving release selector.

If adopted, each migration PR would record a reviewed non-regression checkpoint against the preceding step and the
unchanged full stock-exit evaluation. The checkpoint would name its evidence and remaining failures without waiving
or redefining the final exit. Both reports would be required for every step; missing evidence would fail evaluation.

The proposed stock-phase exit requires candidate/fork ratios >=1.0 for `acq_s`, `used_s` and `pics_s`, and <=1.0 for
`step_ms` and `render_ms` in every `fork` view. For blind time, use the [benchmark plan](#benchmark-plan) above:
report its two estimates together and use its one-boot pair requirement for improvement claims. The stage CPU
measurements above do not establish parity or blind time.

### PR series and per-step exit evidence

Status on main at 22 December 2026: **merged** means the named slice landed, **open** means work remains in the
step, and **not started** means no implementation slice is identified here. PR numbers identify merged slices, not
proof that the full exit evidence is complete. Step 3d was added to the series after the original proposal.

| Step | Status | Merged PRs and remaining work |
|---|---|---|
| 0 | open | #1036 and #1052 landed picture counters; #1058 has `tools/device-bench.py` record them with the link payload and both blind-time estimates; #1057 gives `tools/flicker-meter.py` a pass or fail verdict for the steadiness gate; #1127 (`acq.cadence_log`, off by default) logs the held fills and reads once a second; complete full-path tails and conservation evidence remains open. |
| 1 | open | #985 pins a link budget, #1022 landed fill cadence and #1108 ends a slow fill when no further record can complete in its wait; #1142 reads aimed batches back to back and #1159 turns that on by default (`acq.flow`, ADR 0122; 4 ch 10 us/div 884 to 895 records a second on the DHO924S); #1125 checks frames 0 and 1 of a batch of up to 128 frames once the settings stand, by default (ADR 0118); #1112 (`acq.read_lead`) stays opt-in, off by default and not verified on a unit; full source-service evidence remains open. |
| 2 | open | #855 landed the CH1 newest-record batch route; #1064 and #1113 moved the sparse grid and the sparse line geometry onto board kernels, #1219 has the line kernel round a column once, as the hull of its pieces (`oos_dsp::lines::planned`), and #1221 keeps NaN fractions out of that hull; sparse service evidence remains open. |
| 3 | open | #912, #921, #924–#927, #932, #952, #959, #961, #1022 and #1088 landed grant, hold and cadence slices, #1088 the lock per view by its rate; #1191 has the merge wait only for a set of the current view (3c), #1217 runs a second trial where a trial keeps the lock on its rate with its free window on time, and keeps the lock only where that one keeps it too (a free window with late pictures still decides at once; 3d); whole-path exit evidence remains open. |
| 4 | open | #963 and #965 landed the near rule and multichannel code walk; #1213 has a decoded frame's channels share their column boundaries (host numbers only); #1166 adds the portable reference for Peak column spans from native codes, not yet called; shared refinement and remaining consumers are open. |
| 5 | open | #1027 and #1045 landed dirty-row folding; #1178 has the fast path collect Dots as saturating pixels instead of wrapping differences; screen clear and the remaining difference-plane bounds remain open. |
| 6 | open | #970 and #973 landed band geometry and batch drawing, #1129 the Dots in them, #1144 a frame only into the bands it reaches; #1148 bounds the unit-count Lines band by a grant and #1189 pins the plan's grant bound in a test; remaining routes and bounds are open. |
| 7 | open | #971 landed Dots on the codes route, #1129 put them into the batch bands; worst-case bounds remain open. |
| 8 | open | #981 landed per-frame measurements on the codes route; #1209 takes a measured window's moments from its codes in one pass; shared-pass statistics remain open. |
| 9 | open | #980 landed dense zoom on the codes route, #1129 its Dots in the zoom bands; sparse zoom and remaining gates are open. |
| 10 | open | #962 landed software Average from read-out words; remaining semantics and removal of replaced decode need proof. |

Each item below is a PR topic; split further when required to keep review bounded. If the gate is adopted, each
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

### Step 2a: the newest record inside its batch, channel 1 dense

The producer asks the workers once per batch, after its frame filters and before it feeds them, whether their view
admits the newest record: channel 1 alone in view and record, not the software Average, the codes route
(`Pipe::admits_newest`; step 3c admits it in every view the workers draw). The answer is the view's generation. It marks the queued copy `Frame::drawn`, puts the record
in the workers' range, and goes with the batch (`Feed::newest`). A drawer draws that frame under that generation only
and otherwise leaves it out once as an obsolete view, so a view change between admission and drawing never leaves a
mark without its contribution. The screen keeps the marked copy as the record for measurements, history and
decoders, draws and counts nothing of it, and the queue's counts skip it: the workers' merge or exclusion is its one
outcome. The screen leaves the picture held as it is for that copy: the merge that brings the record renews it, as
it does for the batch. A STOP read again keeps its own number for its data and carries the batch's
(`Frame::origin`); it earns no credit, with or without `origin`: the acquisition it names has its own outcome
wherever it was counted, used or left out, also where the screen never saw it. Changed: the newest dense channel-1
record is drawn by the workers, not on the frame loop; proof: host tests of the producer, the drawers and the frame
loop (see the pull requests); unit run pending.

### Step 3b: whole-path grant

**What the planner can read today.**

- In `ui/src/drawpipe.rs`, workers update `Cost` once per worker batch with work drawn. Its two `u64` fields
  hold the view generation and smoothed elapsed nanoseconds per frame. A different generation starts a new average.
  Before 3b-1, `Pipe::grant` used the worker count and a fixed 33 ms period, returning the caller's cap without a
  matching sample; 3b-1 replaced it with the admission below.
- In `ui/src/stages.rs`, the acquisition thread times Read and Intake per delivered batch and adds its payload
  (three cumulative `u64` counts of reads, frames and bytes). The frame loop times Step, Render and Present per
  screen step and Show at asynchronous presentation. Each stage has process-lifetime wall and thread-CPU tails,
  each 256 eight-byte bucket counts. Read includes trigger wait and can include help on the acquisition thread.
  These marks describe elapsed dependencies and CPU use on that thread. They do not measure the GPU helper's CPU.
- In `board/pipe.rs`, the acquisition thread, drawers and UI update process-wide atomic `u64` record counters at
  intake, claim, merge or exclusion. `InFlight` adds queued and screen-held records to intake, unclaimed and drawing
  inventory. Use these counts to reconcile outcomes across a step. Only a successful reservation grants capacity.
- The board profile declares fixed, per-KiB, descriptor, record and dirty-area terms (optional pairs of `u64`
  p50/p99 nanoseconds) and parallelism. The DHO service terms are unknown. The measured worker figures above
  describe particular views. Neither source supplies a measured whole-path capacity.
- In `drawpipe/ledger.rs`, each of Transport, Samples, Retained, Contribution and Presentation has a bound and a
  live allocation count (two atomic `usize` fields per owner for the life of the ledger). A producer charges before
  production, and the returning owner releases after last use. Refusals per owner and failed releases are cumulative
  atomic `u64` diagnostics. Presentation had zero declared slots until 3b-2, which charges the outputs' scan-out
  buffers there (below). Allocation counts alone say nothing about the bytes held by a deep retained record.

**Proposed grant.** Open one reservation per batch and view before arm. Through the injected board interface, the
shared scheduler on the acquisition thread receives the planned record count, bytes per record, planned source time
and injected time. It returns a record count and an opaque reservation. The board alone decides legal geometry for
arm or prearm. Keep that geometry for the subsequent read.

For a measured worker route, the ceiling in records is `min(cap, floor(W * P / c) saturating_sub U)`.
`W` is the drawer count fixed at pipe startup. Express the current screen period `P` and worker cost per record `c` in
nanoseconds. The frame loop publishes `P` in its step clock (`pacing::Steps`, below) for timer or flip pacing.
`U` is the live `unclaimed` count. Feed adds records and claimers subtract them. The `drawing` count includes maps
already waiting for merge. At a view change, scale the previous cost by the ratio of record bytes only for the same
channel set, drawing kind and acquisition mode. Without a comparable sample, try the smallest legal batch using
declared startup service bounds. An unknown bound needs qualification before this route can claim capacity.

Choose the largest legal batch within that ceiling whose service and storage fit. For each participating CPU,
subtract already reserved work and protected analysis and display service from its declared time through the target.
Charge each stage on the CPU that runs it, including acquisition-thread help. Combine serial elapsed dependencies
along the path and take the latest finish of concurrent branches. The adapter supplies the service profile, the
storage owners declare pool sizes and maximum live bytes, and the frame loop supplies the period and output service.
The progress shares and service margins need measurement and review. Zero cap, exhausted service or a ceiling below
the legal minimum declines the worker route. No arm follows an unfunded reservation.

Take the Samples charge before arm and reserve Retained space for the newest record. Drawers charge Contribution
before producing maps or Average runs. Preserve the two screen sets in the mailbox bound. Check worst-case live
bytes for allowed allocation mixes, including overlap across a view change. On the DHO stop/read/rearm route, start
each successor from the uncapped settings plan and refresh admission before prearm. Keep already armed geometry
through read. Return a lent buffer to Transport after its last reader. A continuous adapter instead issues source
credits only for reserved input and returns them on safe transport retirement, independently of screen ticks.

After the bounded, interruptible buffer wait, the proposed newest-only fallback funds one drawing candidate before arm.
The board must fund the legal physical read in its free Transport-charged DMA buffer, the Retained copy and service
through presentation. Keep the DMA charge through the copy. If any resource is unavailable, count one blocked
opportunity and leave the source unarmed.

**Reservation and delivery (proposed).** The acquisition thread freezes the following fields before arm. Step 3c
reads the reservation through the board interface.

- Batch ID, first physical sequence, `Batch::stamp` (the board's `hw_stamp` at arm), mapping generation,
  admission step and original target step (six `u64` fields).
- Physical capacity and funded candidate count (two `u32` fields), and batch kind (one byte for full, newest-only or
  single record). Full funds up to capacity. Newest-only always selects the last delivered sequence. Single funds one.
- The board owns the exclusion plan. For these kinds it needs at most one typed prefix: cause (`None` or
  `NoBuffer`, one byte) and maximum count (`u32`). Full and single have zero planned exclusions. For a newest-only
  physical capacity of N, reserve the relative range [0, N-1) under NoBuffer, conditional on a newer record arriving.
  All other cause counts start at zero. Data-dependent trigger checks belong to delivery or decode.
- One typed pool handle per owner (Transport, Samples, Retained, Contribution and Presentation). Each is a `u32`
  index into that owner's bounded reservation table with a reserved absent value. A slot follows the allocation
  through last use. Keep it unavailable for reuse while any batch, reader or device operation can still refer to it.

At delivery the acquisition thread seals the observed count M once. Acquired sequences start at the frozen first
sequence and cover M records. Return unused service and slot reservations then, keeping live allocations charged.
Full membership covers [0, M). Newest-only with M positive seals one member at offset M-1 and applies the planned
prefix to [0, M-1). With an empty delivery both sets are empty. Transfer only actual acquisitions into inventory,
retire each excluded sequence from intake once, and pass the remaining membership to the barrier. This replaces
today's post-read `avail - 1` NoBuffer debit in `hw/batch.rs`. Apply subsequent filters only to remaining members.
Unused physical capacity incurs zero record exclusions.

**Original target (proposed).** The frame loop publishes a coherent snapshot of the current numbered step, the
monotonic deadline for the next step start and the period (three `u64` values, times in nanoseconds). Count each
started step, including one without a merge. On the timer, the next start is the previous actual start plus
`pacing::TIMER`. On the flip clock, project it from the pacer's due vblank anchor, divisor and panel period.
Account for a due step held by a pending flip and refresh the projection on flip completion or timer fallback.
Decline admission without a qualified timing bound.

Choose the earliest future step whose start cutoff can accept all pre-merge work and whose reserved merge and
output service can finish presentation within that step's output deadline. Project each stage from admission on
the same monotonic clock, including fill, read, intake, unclaimed records, remaining claimed work and earlier
reservations. Carry queued output and helper work into the output projection. For current step S, next start D and
period P, candidate S+1+k starts at D+kP and has an output deadline of D+(k+1)P. Use this same schedule for
admission and the frozen target. Missing the merge cutoff cannot be repaired by spare time after it.

For example, admit 1 ms before the next timer tick. With 2 ms still needed before merge, the earliest target is
S+2 if output fits there. With 0.5 ms before merge and output that fits in S+1, the target is S+1. A slower output
can move the proposed target before arm. Later reads, clock changes and missed steps never renumber an admitted
batch's target.

The board supplies planned fill and record-span time. Intake uses a per-view batch average, an assumption to verify
against intake CPU and payload observations. Worker elapsed time includes contention. Check acquisition-thread help
within Read, representation work and handover within the worker interval, and analysis, merge and display work
within the screen step. The stage tails are cumulative observations. Check helper CPU separately.

Several batches can share a target. Carry each late batch's backlog into later admission. A late trigger alone does
not make the held picture late. Until the whole-batch barrier lands, a merged set reports its oldest target.
At the barrier, commit each batch once against its own target. Feed its newest member through the same checks.
A newest record rejected for wrong slope or an off-trigger second frame of two earns zero drawing credits and one
`Filtered` exclusion. An eligible newest earns exactly one drawing credit at first commit (ADR 0098). ADR 0088
decision 8 preserves legacy `:SYSTem:STATe?` accounting: wrong slope remains a sub-count of `used`. The Retained
measurement tap and STOP rereads earn zero additional drawing credits.

**Settings and picture mapping.** Today the board advances `hw_stamp` for a changed prior request if the stamp has
not already advanced. A change to the worker's `Key` (including trigger level) or the stamp advances `View::gen`.
In host probes a trigger-level change retired a pending deposit and queued record while the picture held. Offset
and time-base changes also redrew the held record without credit. Zoom advanced the worker generation with a stable
stamp. Today's `HeldView` comparison covers the held record's horizontal, vertical and zoom reprojection.

Step 3b proposes a separate mapping generation so the existing worker invalidation can still reject work computed
with old trigger settings. The barrier compares exactly two frozen identities: `Batch::stamp` and the mapping
generation. The UI publishes the pair coherently before new admission. Advance the stamp for any trigger-only edit
that affects eligibility, including software-only checks when the board request stays equal. Reuse an advance already
made for the same edit. The presenter advances the mapping generation once when the effective picture changes:
dimensions, Dots, acquisition mode, active Average count, channel enable/scale/offset, time base, delay or zoom
geometry. Compare these inputs even when the board request stays equal. Carry the pair through every route,
including queued records and worker handovers.

Either mismatch retires pending work once. A stamp-only change keeps the picture. The presenter clears old pixels
once per mapping transition, even with no incoming batch, then reprojects the held record if available without
drawing credit. Use `HeldView` for that redraw. When both identities change, the same transition clears once and
the same terminal outcome rejects each old batch once. A subsequent stale handover cannot clear a newer picture.

Commit, cancellation and obsolescence compete for one proposed atomic outcome byte per batch. Only the successful
transition accounts for the outcome. Obsolescence counts one batch and its still-unaccounted records once under
`ObsoleteView`, including the newest only once across feed and tap. A cut before delivery cancels without a
read-record exclusion. A DMA fault of unknown extent also increments the unknown-fault counter. Keep charges to
last use, including safe return after cancellation. A failed return keeps its charge. Changing the mapping after
commit clears the picture without reclassifying the records. Single and stopped frames can use the same barrier
for immediate publication. The STOP transition for an already complete batch remains open below.

**Presentation owner.** The proposed frame-loop owner declares the count of scan-out buffers actually allocated
by each output (`drm::Display` requests three). Charge a specific free buffer before CPU fill or GPU submit. Keep
the front and any pending previous buffer charged. When no eligible buffer is free, hold the same-view picture and
leave sealed batches in bounded Contribution storage. Acquisition continues within its own bounds. On the GPU route
collect the helper result before flip. Release the buffer only when flip completion proves that the last device user
has retired. A failed collect retains the charge. Verify the helper's input-map lifetime before wiring retirement.
Presentation charges on independent display storage do not block source START.

**Overload (accepted, ADR 0088 decision 12).** Safety, control, cancellation and ownership return always progress.
Protect useful analysis and presentation, then allocate discretionary capacity to acquisition, analysis, remote
snapshots and new-content presentation, in that order. Preserve admissions to commit or named exclusion. Count
unarmed opportunities separately. Only declared latest-value telemetry and unadmitted presentation requests may
coalesce. The proposed mechanism preserves the newest analysis tap, screen contribution slots and frame-loop output
service. In 3b-1 remove `Ui::fast_max` as an independent admission limit (`fast.take` starts at `board::QUEUE_MAX`).
Keep the queue storage bound and retain the timing behind `fast_take_next` as a presentation service input.
Carry overflow to the next step with its original target. Queue draining cannot discard
an admitted record as `NotTaken`. The progress bound and retained-queue loss policy remain for review.

**Proposed readings.** At each decision the acquisition thread publishes the paired cap and grant (two `u32` record
counts, latest decision) and accumulates blocked opportunities and pre-delivery cancellations (two `u64` counts).
At presentation the barrier records positive slip against the original target. Admission freezes latest completion
times for source, intake, draw, merge and output by working backwards from the chosen cutoff and output deadline.
Each stage owner writes one completion timestamp when its whole stage finishes (the last required chunk for draw).
On publication the barrier compares these times to the frozen deadlines in dependency order, breaking ties in that
order. It writes the first stage that missed its deadline into the one-byte first-delay field and counts its cause once
on late publication. On invalidation count obsolete batches and excluded records separately.

The frame loop counts each held screen step once. Record the observed output wait and apply the disjoint held-step
cause the maintainer chooses below. Test the frozen deadline independently of worker activity. These totals use
`u64` for the life of the process.
Snapshot Presentation charged/bound (slots) with refused allocations and failed
retirements to distinguish a busy output from idle input. Attribute output failures at the output owner because
the existing failed-release count covers all owners. The public query format remains open.

**Proposed cost.** Each UI step publishes the 24-byte clock snapshot using the frame loop's existing time.
Per admission read this snapshot, the 16-byte worker cost, eight bytes of backlog and two pointer-width fields per
owner checked (80 bytes across five owners with eight-byte fields). These are field payloads before synchronization.
Use completion timestamps once per stage per batch, reusing existing event times where available. Keep the two worker
time reads per worker batch. Add no per-record clocks, allocation or sample copy.

Replace the proposed 64-byte batch budget: the six identities and step/sequence fields take 48 bytes, five stage
deadlines and five completion timestamps 80, five handles 20, and four counts 16 (physical, funded, exclusion prefix,
delivered). Allow six bytes
for kind, exclusion cause, sealed flag, outcome, completed-stage mask and first delay. That is 170 bytes of fields
before padding. Target at most 176 bytes inline per batch including alignment, and 16 bytes per accumulator for
target tracking. These are proposed limits. In 3b-2 check actual layout including atomics and padding on each target.
Bound total storage separately: batch slots times padded slot size, accumulators times padded tracking size, plus
each owner's maximum simultaneous table entries times its padded entry size, including ledger bookkeeping, reserved
service and any lists of allocations. Charge the underlying buffers at full live size. Include bounded event
storage and synchronization in the pool proof. Establish sizes and maximum concurrency before accepting a profile.

In addition to the clock snapshot, budget one eight-byte held-step update per tick, eight bytes for the decision pair
and at most two eight-byte counter updates per outcome. Account for the projection per batch as one read and one
write of an eight-byte reserved-time total per declared resource. Resource count is fixed by the adapter profile.
These are design estimates. A unit run must measure payload bytes/s, reads/s, records/s and link utilization.

These changes are a plan only. Whole-path capacity and timing have not been verified on hardware.

**Proposed host tests.** Drive the production interface with injected time and explicit completion events.

- `whole_path_fits`: vary period, worker cost, backlog, legal geometry and record bytes across view changes.
  Check zero cap, exhausted service and a legal floor above capacity all decline. Withhold a charge and assert zero
  arms. Reproduce the HAL host case `without_work_the_wait_is_unchanged`: ten armed and one read. Full membership
  seals one, returns nine unused places and waits for one completion, with zero exclusions for the other nine.
  At timeout, assert newest-only funds one candidate before arm. Deliver four of ten: acquire four, exclude offsets
  0 through 2 once under NoBuffer and retain offset 3 in flight. If eligible, commit it once; if filtered, record
  one Filtered and zero drawing credits. Both cuts finish with zero in flight. The six unfilled places count nowhere
  as acquired or excluded. Check wrong-slope legacy statistics separately. Exercise both timer examples above.
  Delay read, intake, helper, analysis, merge and presentation in turn. Assert the record count, target, progress and
  each owner's live bytes and slots against declared fixture capacity, including the largest allowed map/run mix.
- `late_batch_keeps_target`: withhold a required chunk across steps. Check immutable identity and target, reduced
  successor admission, one named late stage and one complete publication. With a mapping change before commit,
  expect one obsolete batch, its uncommitted record count and zero publications. Change only trigger level and check
  the picture holds. Change the mapping and check uncredited reprojection. Exercise filtered and eligible newest
  records, retained taps and STOP rereads, and reconcile drawing credit by sequence.
  STOP before delivery gives one cancellation and zero acquired records. An unknown read fault also counts the fault.
  Race each cut against completion in both event orders and
  reconcile outcomes and inventory after each event.
- `scanout_retires_after_flip`: hold a helper result and delay a flip. Fill every buffer and verify that no busy
  buffer is reused, the picture holds and intake continues within its bounds. A failed collect stays charged.
- `full_pools_make_progress`: sustain excess demand with readers held. Inject control, cancellation and returns
  between ticks. Assert command completion, retirement and a terminal outcome per admitted record. Observe a useful
  analysis result and a newly presented whole picture within the fixture's reserved steps while demand continues.

Step 3b can split at the admission interface: first grant and pre-arm charge, then step targets and output ownership.

**3b-1, landed: grant and pre-read charge.** The board asks `Workers::admit(cap, floor, pool, ahead)` for a fresh
arm and again before prearm (`hw/plan.rs`). The ledger's `ceiling` is `min(cap, floor(W * 7/8 P / c)) saturating_sub
U`, with `P` from `pacing::period_ns` (seven eighths of it, `STEP_SHARE`, since 3c: a whole batch takes time besides
its drawing, and batches further apart than the steps leave steps without a batch; at 4 ch 1 us on the unit about
5.5 % of a step), `c` the view's measured cost (the plan while unmeasured; since 3b-2 the last
comparable view's, else the legal minimum, below) and `U` the live
`unclaimed` count. A zero cap, a ceiling below the board's legal minimum while records are still unclaimed, or a
refused `Samples` charge declines. An idle pipe admits the legal minimum even above one step's capacity: indivisible
work that finishes in a later step, else such a view would never be armed and measured again. An admission is a
`ledger::Reservation` that holds the batch's `Samples` charge from before its read. The board keeps it with the armed
range (`Armed`), through the read, and hands it on in `Feed::reservation`; `Home::lend_reserved` lends the buffer with
that charge. A fresh arm is funded before it is armed: the thread waits, bounded and helping, for a funded admission,
which replaces the wait for `lent() + 2 <= POOL`. A batch armed ahead is admitted at prearm without a charge and
funded before its read, with the same wait. Its ceiling subtracts no `U`: the reader places bound its backlog
instead. Its read is funded only when one of the `Samples` places (`pool - 1`, two with the DHO's pool of three) is
free, so the readers then hold at most the batch fed just before it, at most one grant; with its own records at
most two grants are in flight. That is the contract 3b-2 builds on: a batch armed ahead meets at most `pool - 2`
grants of backlog. What is unclaimed at prearm belongs to the batch whose place it takes, and subtracting it would
shorten the successor below one step's work without lowering that bound. When no funding
comes, nothing is read (a fresh batch is not armed; one armed ahead stays armed) and one blocked opportunity is
counted. A reservation dropped before its batch is read (disarm, new settings, a failed read) is cancelled and
counted; one read and not fed goes back unused, without a count, as in the ten-armed, one-read host case. The ledger
keeps the latest cap and grant in one word and the blocked and cancelled counts; there is no new remote query.

A first version charged the batch armed ahead at its prearm. With the board's pool of three, two reader places, the
batch being read held one from its arm, so the successor found a place only when the batch before was drawn to its
end: the prearm was declined on nearly every pass of a dense view, each batch then waited for a place, was armed
fresh and filled without overlap, and the fresh ceiling subtracted the batch just fed. The unit measured 15 to 24 %
fewer records a second at 200 ns and 1 us/div (`fork` views, two runs). Funding before the read keeps main's overlap
and main's guarantee: the read of a batch armed ahead still waits until the batch before is back, as
`lent() + 2 <= POOL` did.

Proof: host tests `ui/src/drawpipe/grant_tests.rs` and `ui/src/board/dho/hw/grant_tests.rs` (zero arms without
funding, a batch armed ahead held before its read, a prearm on every pass while the readers draw the batch before,
the read batch's own reservation at prearm, the STOP replay after an unfunded pass). Verified on the unit,
2026-12-07: arm and fill overlap the drawing again, records a second at main's level in the dense CH1 views and
4ch-1us, the raw read again at STOP under load, and no growth of `NotTaken` or `NoBuffer` while the screen lags. Not
verified on hardware: a STOP inside a funding wait (not observable on the unit) and a pass that reads nothing after
the 200 ms wait. Changed on hardware: batch sizes and when a batch arms.

**3b-1, landed: no admission limit on the screen's drain.** `Ui::fast_max` is gone: the screen drains up to
`board::QUEUE_MAX` a step, oldest first, and leaves the rest queued for the next step; draining leaves no record out
as `NotTaken`. `fast_take_next` still measures what fits a step, as a presentation service input. The thread decodes
up to `QUEUE_MAX + 1` records of a batch on the queue route (`Shared::take`). Proof: host tests in `ui/src/wave.rs`
and `ui/src/ui/acquisition_tests.rs`; verified on the unit, 2026-12-07: no growth of `NotTaken` while the screen
lags.

The maintainer's decisions for 3b and 3c (2026-12-05): the queue route without workers does not survive step 3c; when
STOP arrives with a complete same-mapping batch, the barrier commits it; a due batch waiting for output capacity counts
under Late.

**3b-2, landed: the step clock and the original target.** The frame loop publishes the step clock
(`pacing::Steps`): the number of the step that began last, when the next one is to begin and the period (`TIMER`
exactly on the timer), nanoseconds on one monotonic clock, as one snapshot without a lock (a sequence count the reader
checks). The three are written together: a step that begins publishes its number with the period and its successor's
start (`pacing::begin`); between steps a look at the clock publishes the period and the projected next start together
(`pacing::look`), never a projection past the step the snapshot names. Every started step counts, one without a merge
too. On the timer the next start is the last start plus `pacing::TIMER`; on the flip clock the pacer projects it from
the vblank the next step is due at, its last vblank event and the panel's vblank period, or the next vblank while a
due step is held for the flip; each vblank event and a fall back to the timer refresh it. The reader never waits: the
acquisition thread runs at a real-time priority and can preempt the frame loop in the middle of a write, so a read
that finds a write in the way four times gives up; the admission then keeps its grant, from the period published last
(one field, whole by itself), and takes no target. The admission reads the snapshot once, for the period of its
ceiling and for its target. The period replaces `pacing::PERIOD_US`.

The board asks with `pipe::Ask`: the planned records, the legal minimum, the pool, armed ahead or not, and the plan of
its source (`pipe::Source`, `plan::source`): how long one record lasts (`plan::record_ns`: all its points at its
rate, a fixed depth included, the same duration as `fill_wait_ms` uses) and the fill after the first record (25 ms, none
when a record lasts that long). A fresh arm takes the plan of the configured record, as the prearm does (with the LA
and an analog channel shown at half the nominal rate, `la::prep`). The workers apply it to the records they grant, not
the ones planned (`Source::ns`): the first record, the others back to back up to the fill's end; the arm, the read and a
slower trigger are not planned yet. `Pipe::admit` freezes the target into the reservation (`ledger::target`): the
source time, then the workers draw their unclaimed records, the records reserved before it (`Ledger::reserved`) and
its own, at the view's measured cost over the drawer count; of steps S+1+k, starting at D+kP, the earliest whose start
that work reaches. Without a whole snapshot, a measured cost or the board's source plan there is no target; the merge
and the output are assumed to fit their step until the output is owned. The ceiling and the funding are 3b-1's: no arm
changes. The batch carries the target to its drawers; a merged set reports its oldest target, and a merge in a later
step counts as late with its slip (`Ledger::presented`, no remote query yet). Proof: host tests
`ui/src/drawpipe/grant_tests.rs` (both timer examples, the target frozen across later steps and reads, the slip of a
late merge, no target without a cost, a clock or a source plan, the grant kept with a write of the clock in the way,
the source time of a sharply reduced grant, one period for ceiling and target), `ui/src/pacing.rs` (the projection
from the due vblank, the next start published always the one of the step after the step published through due, held
and fall-back steps, whole snapshots under a concurrent writer, a read that does not wait) and
`ui/src/board/dho/hw/grant_tests.rs` (the source plan of a fixed depth, of a long and of a short record, the plan
with each admission). Not verified on hardware: the projection on the panel's vblanks and the late counts on a unit.

**3b-2, landed: the batch record.** Each admission makes one record (`drawpipe/record.rs`), shared by the
reservation, the batch, its buffer's lease and the drawers' maps; one allocation per batch, none per record. Frozen at
admission: its number (`Ledger::next_id`), the step it was admitted in, the mapping generation it was admitted under,
its target step, and a deadline per stage, worked back from the target (`Record::deadlines`): the drawing by the
target's start, the source and the intake earlier by the drawing the projection gave it, the merge and the output by
the target's end. The intake's own service and the merge's and output's are not planned yet: the stage clocks measure
them, and the output's joins with its ownership. Written once at delivery: the number of its first record and the
board's settings stamp, zero included (a delivery flag says whether they are written). Each stage's owner stamps its
completion once on the step clock: the source when the board has read the batch (`board::pipe::Reservation::read`, from
`Armed::consumed`), the intake when the batch reaches the drawers, the drawing when the last share of its buffer is let
go, the merge at the merge; the output when the output is owned. Only the batch's first publication is accounted, on
time or late (a publication state, written once): a batch split across drawers reaches more than one merge before the
barrier, and the later ones count nothing. At a merge after the target the first stage past its deadline, in dependency
order (a tie goes to the earlier stage), is kept in the record and counted (`Ledger::late_by`; the merge itself when no
stage before it was late), with the late merge and its slip. A stage before the merge that has not completed by then
counts as past its deadline once that has passed: a drawer hands its part of a batch on before the last share of the
batch is drawn, so a merge can publish a batch whose drawing nobody has stamped yet, and its later stamp cannot correct
the first publication. The 1st, 2nd, 4th, 8th, ... late merge is logged with the batch's number, admission step, view
generation and first late stage. Until the barrier, a merged set carries the record of one of its batches: of those not
published yet when the set was drawn or folded, the one with the earliest target, so a batch split across merges does
not hide another's first publication. The other batches of the set get no merge stamp and stay unaccounted until the
barrier: those with a later target than the one published, and all of them when that one was published by an earlier
merge after the set chose it (a drawer's set chooses as it draws and folds, not at the merge). A late batch's backlog
stays in the unclaimed records and the reserved work, so the admissions after it are smaller. The record took 152
bytes on 64-bit targets, checked at compile time against 176 (identity and steps 40, target 16, five deadlines and five
completions 80, delivery 16, the delivery flag and the publication state 1 each, the clock 8, padding); 160 with the
seal below. Proof: host tests `ui/src/drawpipe/grant_tests.rs` (`late_batch_keeps_target`
without the barrier's parts: a drawing withheld across two steps keeps the record's identity, target and deadlines,
the successor is granted 40 of 50 with the 10 not drawn, the late merge is counted once under the drawing; the
deadlines worked back from the target and the first late stage in dependency order; a batch half drawn and handed on
while its last share is still drawn is late under the drawing; a batch merged in two parts does not hide the first
publication of a batch merged with its second part). Not verified on hardware.

**3b-2, landed: delivery seals the membership.** At delivery the acquisition thread seals the observed count M once
(`Reservation::seal`, from `BatchRun::take` right after the records are counted acquired, before the successor is armed
ahead, whose admission freezes its target behind the places still reserved): the record keeps the places granted and M,
its members the records 0..M (a full batch; the newest-only kind comes with its fallback), and the places no record
filled leave `Ledger::reserved` at once, with no exclusion; the members stay reserved until they are lent or given back.
An empty delivery seals two empty sets. The post-read `avail - 1` NoBuffer debit is gone: the workers take a batch with
its buffer only when the board has another to read the next one into (`BatchRun::swap_buffer`). A batch funded before
its read always has one, its readers' place; one without (a short plan of up to four records, which is not admitted, or
workers without a ledger) takes the queue route instead, every record kept or filtered once (3c PR 1 removes that
route: a short plan is funded, and the share of one without a buffer is left out under NoBuffer, below). Changed: such
a batch's records reach the screen instead of being left out under NoBuffer. Proof: host tests
`ui/src/board/dho/hw/grant_tests.rs::ten_armed_and_one_read_seal_one_and_give_nine_places_back` (`whole_path_fits`, ten
armed and one read on the simulated unit: armed with ten, one read, sealed with one member of ten places, nothing left
out, nothing reserved, no cancellation; `a_successor_armed_ahead_sees_the_places_the_seal_gave_back`: with arming ahead,
the successor is asked with the one member reserved, not the ten places), `ui/src/drawpipe/grant_tests.rs` (the seal
gives the nine places back at once and once; an empty delivery) and the queue route's test in
`ui/src/board/dho/hw/recovery_tests.rs`, which 3c PR 1 replaces. The record grows to 160
bytes with the seal (granted and delivered, eight bytes). Not verified on hardware.

**3b-2, landed: a new view's first grant.** The board also gives the bytes of one record as read (`Ask::bytes`,
`seq::frame_bytes` of the batch, from the configured record before a prearm and before a fresh arm alike). The
workers keep with their measured cost the kind of drawing it was
measured on (`Kind`: the channels drawn, lines or dots, the acquisition mode, the picture's size, and with the zoom on
the zoom picture's channels, time base and size, as it draws each record a second time) and the bytes of a record
(`Cost::note`, from each worker batch). A new mapping of the same kind takes the last
cost scaled by the ratio of record bytes until its own is measured (`Cost::per_frame`); without a comparable sample
(another kind, a record's bytes unknown, nothing measured yet) the admission grants the smallest legal batch, five
records, whatever the backlog (`ledger::ceiling`), and its drawing measures the view: ADR 0088 decision 4's
conservative first grant. That replaces the planned count, which armed a whole plan before anything of the view was
measured. The scaling is an assumption to check against the costs measured on a unit. Changed: the first batch after
a change of view to another kind, and the first ever, arms five records; with the same kind it follows the scaled
cost. Proof: host tests `ui/src/drawpipe/grant_tests.rs::a_new_views_first_grant_scales_the_last_views_cost`
(`whole_path_fits`, record bytes across view changes: twice the bytes half the grant, half the bytes twice, unknown
bytes, other channels, the Average, dots, the zoom, a resized picture and another zoom time base, zoom channels or
zoom size the legal minimum, the new view's own cost once measured), the
ceiling and admission tests, and `ui/src/board/dho/hw/grant_tests.rs::every_admission_brings_the_plan_of_its_record`
(the plan and the bytes with every admission, fresh ones included) and
`ui/src/board/dho/hw/grant_tests.rs::a_fresh_admission_with_the_la_plans_the_configured_record` (with the LA and CH1
shown, a fresh admission's plan is that of the configured record, at half the rate). Not verified on hardware.

**3b-2, landed: the admission funds the path's storage.** A reservation is funded (`Reservation::fund`) with every
charge its batch needs before it is read, or with none of them: the `Samples` charge of its buffer as before, the
`Retained` charge of its newest record, which the queue to the screen takes for it
(`board::pipe::Reservation::retained`, `Queue::push_back_held`), and in the software Average the `Contribution` charges
of its runs, one per `AVG_CLAIM` records, which go with the batch to its drawers (`Batch::runs`) and back with it when
unused. The Average's batch is no longer than the runs the screen has room for, and is declined below the legal minimum.
A refusal of any owner leaves the batch unarmed (a fresh arm) or unread (one armed ahead) and is counted per owner; what
the call would have taken goes back. The drawers' sets need no charge per batch: one per drawer, one it folds and the
screen's two are bounded by the drawers, not by the batches (`Mail::bound`); the runs may take their room, and a set
refused there leaves its records out under NoBuffer, counted. `Presentation` is not funded by an admission: a full
output holds its picture (overload policy), and its owner comes with the output's ownership. The reader-place bound of
3b-1 stays: a batch armed ahead is funded only before its read. Changed: in the Average, a batch waits for the screen's
room for its runs instead of being read and left out under NoBuffer; a record queued as the newest of its batch is
charged before the read. Proof: host tests `ui/src/drawpipe/grant_tests.rs` (`whole_path_fits`: a withheld charge of
`Samples`, `Retained` or `Contribution` admits nothing and keeps no other charge, a full output refuses nothing; each
owner within its bound with the largest map and run mix, runs and sets across a change from the Average to maps) and
`ui/src/board/dho/hw/grant_tests.rs::a_withheld_charge_gives_zero_arms` (zero arms with the readers' buffer or the
queue's last place withheld). Not verified on hardware.

**3b-2, landed: a scan-out buffer stays charged until its flip retires it.** Each output (`drm::Display`: the panel, and
a monitor on HDMI) keeps who uses each of its buffers (`scanout::Scanout`) and declares the buffers it allocated, three
each, as the `Presentation` bound of the ledger once the pipe has started (`Ledger::widen`; `narrow` when a monitor is
unplugged), through `scanout::Charges`, which the draw path registers: the display is below it (ADR 0049). A free buffer
is charged before the CPU copies a picture into it (`Display::present`, `present_scaled`) or the helper is sent a frame
for it (`Display::free`, now `Option`); the one after the shown buffer first. It stays charged while it is filled, while
its flip is asked for and while it is on the screen. The panel's flip event retires the buffer shown before it; flips
complete in the order asked for, and an event that comes after a mode set showed a later picture (a late event, then
EBUSY and SETCRTC) retires only its own buffer, which stays charged until then. A mode set that returns retires the
buffer shown before it. The monitor asks for no flip events (they come on the panel's file): the kernel accepting its
next flip or mode set proves the one before completed, as it refuses a flip while one is in work (EBUSY; assumed from
the kernel's atomic helpers, not verified on hardware); a refused flip releases its unshown picture. The monitor's black
bars are written into a buffer when it is charged, no longer into every buffer, the shown one included. A buffer nobody
charged is never flipped. With every buffer in use the output takes no new picture: the screen holds the one it shows,
the step is counted at the output and as a refused `Presentation` charge, and the GPU route sends no frame that step.
Acquisition is not held: `Presentation` does not block START and refuses no admission.

A held step: on the timer clock the panel reads the flip events already in its DRM file before each charge, without
waiting, so a late event retires its buffers, as nothing else reads them between steps (`Display::charge`). On the flip
clock it does not: the frame loop's wait wakes on the file and `frame_due` reads it, flips and vblank alike, and a read
inside the step would take the vblank event from both, delaying the next step and moving the pacer's anchor (`Device`
says which clock runs, `Display::read_in_step`). Only the panel reads, as the monitor asks for no flip events and its
copy of the file carries the panel's. When the panel still finds no free buffer on the GPU route, a monitor whose
picture the GPU makes holds too that step, as no frame is sent; one the CPU draws (its own layout, the workspace, or
the panel's picture read back every frame) goes on as in any step. A screenshot asked for is kept until a step whose
picture went to the panel (`Display::holding`; `Device::chores`), so it never saves an older `cv`. A monitor unplugged
while the helper still makes a frame in one of its buffers (its ticket pending, or a collect failed and the helper not
reaped) is closed only once that frame is collected or the helper reaped (`Display::in_gpu_work`; `Device::hdmi_watch`
looks again the next frame), so its buffers are neither unmapped nor their charges given back while the helper may
write them. The two guards in `Device` (the screenshot's and the close's) are one condition each on these `Display`
answers, which the tests below drive; `Device` itself needs the DRM device and the helper, and no host test reaches it.

The helper's input lifetime, read before wiring retirement (`gpu/oos-gpu.c`): its layers and trace maps are copied
into its half of the arena at `Gpu::submit`, so oos-ui's own maps are free when `submit` returns; the arena half is not
written again before the frame is collected; the helper answers after `glFinish`, so a collected frame is done writing
its target and reading the arena. The flip follows the collect. A collect that fails releases nothing: its buffer
stays charged while the helper lives. The helpers are numbered as they start and counted when reaped
(`scanout::HELPERS`, gpu.rs); a buffer charged for helper `n` and never shown is released once `n` are reaped (the
GPU route ends on a failure, dropping and reaping the helper; its GPU work is assumed done then, not verified on
hardware).

Not in this step: the output's service joining the target and the `Output` stage's completion stamp, which need the
batch shown in a picture tied to its flip; they come with the barrier. No remote query for the held steps yet.
Before, the buffer to fill was chosen by index (the one after the front, or neither front nor the one before it),
which the strict rotation of three buffers kept apart from the ones in use without checking it. Changed: the
monitor's bars no longer blacken the buffer on the screen when the picture's size changes; a mode set that fails
leaves the picture before it as the one shown; when every buffer is in use (a helper frame given up while a flip
event is late) the picture holds instead of a buffer in use being filled. Proof: host tests
`ui/src/scanout.rs` (`scanout_retires_after_flip`: the first picture by a mode set, a helper frame collected and its
flip delayed, the next helper frame held uncollected; every buffer in use, so eight further charges are refused and
counted at the output, the shown picture holds, the source is funded up to its own `Samples` bound and refused there,
START's teardown passes with three `Presentation` charges; the delayed flip retires the first picture, which the CPU
takes next, never the buffer whose collect failed; that one stays charged until its helper is reaped; the late event
after a mode set, the monitor's proof by a later accepted flip, a buffer not filled never shown, a ledger found
later, `a_buffer_in_helper_work_keeps_its_output`) and `ui/src/drm.rs` on a pipe in place of the DRM file, run in
CI's Linux build (`free_reads_the_flip_events_that_came`: on the timer clock, two flip events waiting and no buffer
free, `free` takes the retired one, the monitor leaves the events to the panel;
`on_the_flip_clock_free_leaves_the_events_to_the_frame_loop`: the flips' and the vblank's events stay in the file for
the wait and `frame_due`; `an_output_with_a_frame_in_helper_work_is_not_closable`).
Not verified on hardware.

Left for 3b-2, in this order, one pull request each:

1. The newest-only fallback after the bounded wait (`whole_path_fits`: the timeout cut).
2. Progress under full pools (`full_pools_make_progress`).

The output's service in the target and the `Output` stage stamp follow with the barrier (3c).

### Step 3c: whole-batch hold and clear

**3c PR 1: the barrier.** A drawer draws the frames it claims of a batch into a set of its own and stages that set
under the batch when it is done with the batch (`stage`), folded on its core into what the other drawers staged of it.
The batch's last holder lets it go only after that (each worker stages before it drops the batch; the helper holds its
batch until it stages, `Helper::batch`), so the batch's end (`Batch`'s `Drop`) is the barrier: its buffer goes back,
its drawing is stamped complete, and its staged maps are folded into the set for the screen (`publish`). The screen's
merge takes that set once a step and nothing else: a batch some of whose frames are still drawn is not in it and
comes whole with a later step, the picture held meanwhile (ADR 0088 decisions 3 and 4). There are no parked sets any
more, and no fallback that merged a drawer's set without the rest of its batch. A set carries the records of all its
batches; the merge accounts each against its own target (`Ledger::presented`), which replaces the oldest target of a
merged set. A mapping change still rejects old contributions once at the merge (an obsolete view), and the presenter's
clear and the held record's redraw (`Ui::redraw_held`) are as before.

The maintainer's decisions for 3c apply as follows. STOP: the first stopped step commits the whole batches of the view
it stopped at that the screen has not merged (`Pipe::commit_stopped`): used, their statistics folded, each batch
accounted, not drawn, since the stopped picture is the newest record's; a batch not whole by then is left out by a
later stopped step. A due batch waiting for output capacity: while every scan-out buffer the outputs declared is in use
(`ledger::output_full`), the merge leaves the whole batches in the mailbox and the picture holds, the step counted
(`Ledger::wait_for_output`, the sub-reason); a batch merged after its target then counts late under the merge. The
queue route is gone for a batch the workers take: every batch of more than one frame they take is admitted and funded
before its read (`plan::admitting`; a short batch keeps its planned count), so its buffer is there to swap in; one read
without (workers without a ledger) leaves their share out once under `NoBuffer`, and its newest goes to the screen.
Batches the workers do not take (no fast path, one frame, the hardware average) still go to the screen's queue; those
modes join the barrier when they move onto the workers. Included: a batch with nothing for the workers is not fed
(`BatchRun::take` decides their share before it swaps a buffer; prepared by ichnograph on `prep/r23-empty-batch`).

Folds: each drawer folds its part of a batch once, into what the others staged, and the whole batch is folded once
into the set for the screen; before, a drawer folded once a screen. With batches sized to a step's work (3b) that is a
few folds a step more; to be checked on a unit (records a second at 4 channels), and replaced by the dirty fold (step
5). Not in the barrier yet: the software Average's runs, which the screen folds in order as before. Changed: a batch
shows in one picture, a step later when its last share is drawn after the merge; short batches are funded before their
read; at STOP a whole batch counts used instead of an obsolete view. Proof: host tests
`ui/src/drawpipe/grant_tests.rs` (`a_batch_is_published_whole_once_its_last_share_is_drawn`: a chunk delayed, the
picture held, the batch published once, late under the drawing;
`batches_merged_together_are_each_accounted_against_their_own_target`;
`a_whole_batch_waits_for_the_output_and_counts_late`), `ui/src/drawpipe/tests/barrier.rs` (through `Ui::step`: a step
shows a batch whole or holds its picture; STOP commits the whole batch and leaves out the one whole after it),
`ui/src/drawpipe/tests.rs::the_drawers_fold_a_batch_once_each`, `ui/src/board/dho/hw/grant_tests.rs`
(`a_short_batch_the_workers_take_is_funded_and_keeps_its_count`,
`two_read_off_the_trigger_point_give_their_reservation_back_unfed`) and `ui/src/board/dho/hw/recovery_tests.rs` (`a_batch_without_a_buffer_to_swap_leaves_the_workers_share_out`,
`a_batch_with_nothing_for_the_workers_is_not_fed`). Not verified on hardware.

Review of 3c PR 1 (ichnograph). The output's capacity the merge reads is the outputs' own: before each step the
outputs retire the flips whose events came and the buffers of reaped helpers (`drm::Display::retire`, `Device::frame`).
On the timer clock (a monitor on HDMI, or `pacing.clock = timer`) nothing read the panel's flip events between the GPU
route's frame and the next step, so the shown buffer, the flipped one and the one the helper fills read as every
buffer in use and the merge held every step. The hold for the output is bounded: `OUTPUT_HOLD` (8) steps in a row,
then the merge goes on while the output holds what it shows, so the set for the screen holds the whole batches of nine
steps at most; the records waiting in it are logged while it is held (`Ledger::wait_for_output`, logged
`merge held for the output: <steps>, <records> waiting, <late merges>` at the 1st, 2nd, 4th, ... held step, and a
late merge's log line names the steps held for the output so far, so a unit's log tells output waits from late
drawing). A publication moves the records and the newest records' statistics of the set it folds into instead of
copying them (`Acc::add`), and a set finds a record in a binary search (`Acc::note`), so its cost does not grow with
the set held. A STOP waits for a publication in progress (`PUBLISH_WAIT`, 50 ms at most), so a batch whole at the
STOP is committed. Round two: the bound does not depend on the caller. A record session's step (a SIM or offline
session while RUN is on) takes the view back, so no batch is admitted to the drawers, and leaves out what they still
hand on, each step; and the set for the screen holds `HELD_BATCHES` (144, sixteen a step over the hold) whole batches
at most whatever the steps do: a batch beyond it is refused at its publication, its frames left out under `NoBuffer`. Where the acquisition thread is the batch's last holder its publication runs on that thread: one
pass over the blocks with counts of the maps of the channels on, before its next read (estimated a few ms at four
channels, not measured). Proof: `ui/src/drawpipe/grant_tests.rs`
(`a_flip_completed_before_the_step_frees_its_buffer_for_the_merge`, the GPU route's frame order;
`a_set_held_for_the_output_is_bounded`;
`the_set_for_the_screen_holds_a_bounded_number_of_batches_whatever_its_caller`;
`a_publication_moves_the_records_of_the_set_it_folds_into`; `stop_commits_a_set_that_is_being_published`, its wait
bound injected and its drawer guarded; `a_publication_that_never_ends_stops_the_stopped_step_only_for_its_bound`),
`ui/src/drawpipe/tests/barrier.rs::a_record_session_leaves_out_what_the_drawers_publish` (through `Ui::step`) and
`ui/src/drm.rs::retire_before_the_step_reads_the_flips_that_completed` (Linux only). Not verified on hardware.

**3c PR 2: the newest inside its batch, the output's stamp and a bounded output wait.** The workers draw a batch's
newest record with the batch in every view they draw maps in (`Pipe::admits_newest`: a view under the record's
settings, not the software Average, whose newest record the screen blends into the average it draws): several
channels, Dots, sparse views, Peak and High res and the zoom alike, and under live compression or the deep window,
where the newest frame's raw read is queued as the record for the screen's other readers and marked drawn by the
workers, who draw the newest as the batch read it. The early-newest route of step 2a (the screen drawing a batch's
newest record ahead of the others, outside channel 1 dense) is gone: a batch shows in one picture with its newest. The
statistics count that record once (the record path's part, the copy's measurement, is fixed on its own). A batch
merged into the picture is in the picture an output takes next: the next `Presentation` charge (a scan-out buffer
taken for a picture, scanout.rs) stamps the `Output` stage of the batches merged since the charge before
(`Ledger::to_show`, `Ledger::shown`; at most 64 wait, only while an output declared buffers). The publication is still
accounted at the merge; the output's service joins the target with a later step. The merge's wait for a free
scan-out buffer is the bounded one of the review of PR 1 above (`OUTPUT_HOLD`, eight steps in a row, the records held
in the ledger); a buffer free again starts the bound over. Changed: in views other than channel 1 dense, and under live
compression, a batch's newest record is drawn by the workers as read (pairs under compression) instead of by the
screen ahead of its batch. Proof: host tests `ui/src/drawpipe/tests.rs`
(`the_newest_is_admitted_in_every_view_the_workers_draw`;
`the_newest_record_is_drawn_only_under_the_view_that_admitted_it`, two channels with Dots and a sparse view: the
picture with the newest that of each frame drawn), `ui/src/drawpipe/grant_tests.rs`
(`the_output_holds_the_merge_a_bounded_number_of_steps_and_stamps_what_it_shows`) and
`ui/src/board/dho/hw/recovery_tests.rs` (`a_compressed_batch_takes_its_newest_and_the_raw_read_stays_the_record`,
`a_batch_fed_through_the_loop_balances_at_each_cut`). Not verified on hardware.

The fresh arm's backlog rule under live compression (the residual risk of 3b-1): where the board arms no batch ahead
for a record (live compression's raw newest and a screen window keep the ring for the read again at STOP,
`plan::prearm_keeps_replay`, or arming ahead is off), every batch is armed fresh after the one before was fed, and its
grant subtracted that batch, still drawn, from its step's work: every other batch came short. Such a fresh arm now
asks in the place of one armed ahead (`Ask::in_place`, `plan::in_place`): no backlog in its grant, as the readers'
places bound it (its funding before the arm takes one), at most two grants in flight. A fresh arm where a batch is
armed ahead after it (the first of a run, one after a declined prearm) keeps the backlog. Changed: batch sizes of
those views. Proof: host tests `ui/src/drawpipe/grant_tests.rs::a_fresh_arm_in_the_place_of_one_armed_ahead_counts_no_backlog`
and `ui/src/board/dho/hw/grant_tests.rs::a_fresh_arm_without_arming_ahead_asks_in_the_place_of_one`. Not verified on
hardware.

**The newest as stand-in for a late batch.** The unit run of the newest inside its batch (2026-12-08, DHO924S) raised
records/s (4 ch 1 µs +24-30 %) but also the late steps: 8 % at 1 ch 1 µs Dots On, 15 % at 4 ch 1 µs, 12-17 % in the
200/500 µs gate views, against 0.1-0.7 % with the early-newest route (verified on the unit). The cause is the barrier,
not the newest's own cost: a merge shows a batch only whole, and a batch whose last share is drawn after the step's
merge shows a step later; with the barrier alone the one view admitted then (1 ch 1 µs Auto) already went from 0.2 % to
5.1 % late steps. The early-newest route covered those steps in the other views, as the screen drew each batch's newest
in the step it came. Now the screen draws the copy of a newest the workers draw as the stand-in for its batch when the
step's merge brought no batch while the workers still draw theirs and the picture is replaced by the next record
(minimum persistence, nothing drawn yet that step). The merge that brings the batch swaps its maps in and replaces the
stand-in, so the record is in that picture once; the stand-in is counted by its batch only, its trigger statistics too,
and the batch's merge is still accounted late (`Ledger::presented`). Under a longer persistence the copy is not drawn:
it would be in the picture twice. Changed: a step whose batch is late shows the newest record alone instead of the
picture before, as the early-newest route did. Proof: host tests `ui/src/drawpipe/tests/newest.rs`
(`a_batch_merged_a_step_after_its_newest_keeps_the_picture_until_it_shows`, minimum and infinite persistence) and
`ui/src/ui/acquire.rs` (`only_a_drawn_new_frame_makes_a_step_new`). Not verified on hardware.

**The stand-in with one channel only.** The unit run of the stand-in (2026-12-08, DHO924S) brought the late steps down
everywhere (1 ch 1 µs 0.05-0.15 %, gate views 0.19/0.45 % with 97.9/99.0 % new pictures, 4 ch 1 µs 0.3-0.45 %), but
4 ch 1 µs fell to 3,413 Dots / 2,891 Auto records/s, against 4,525 / 3,598 without the stand-in and 3,812 / 3,349 on
main (verified on the unit; 1 ch 1 µs −4 %, 2 ch 1 µs −7 %). The stand-in clears and redraws every channel's map on the
frame loop at the start of a late step, and the merge a step later replaces them all again; that work grows with the
channels shown, the late steps it saves do not (why it costs the workers that many records is assumed, not measured:
the frame loop holds a fast core the acquisition thread also draws on while it waits for the workers, and the screen's
maps are copied to the GPU once more). Now the stand-in is drawn only on a picture of one map (`STAND_IN_MAPS`: one
channel, no zoom); with more, the step keeps the last picture until the merge, as before the stand-in. Changed: with
two or more channels (or the zoom) a step whose batch is late is Late again (up to 15 % of the steps at 4 ch 1 µs on
the unit before the stand-in), and the records a second are the ones without it. Proof: host tests
`ui/src/ui/acquire.rs` (`a_record_stands_in_for_its_batch_only_on_a_picture_of_one_map`) and
`ui/src/drawpipe/tests/newest.rs` (`a_batch_merged_a_step_after_its_newest_keeps_the_picture_until_it_shows`, two
channels). Not verified on hardware.

**The merge waits for a batch due in its step.** The short unit run of the stand-in with one channel (2026-12-08,
DHO924S) kept the records a second (4 ch 1 µs 4,445 Dots / 3,888 Auto, main 3,812 / 3,349) and the one-channel and
gate views (1 ch 1 µs 0.00 % late, 500 µs gate 98.8 % new), but 4 ch 1 µs Auto was late in 13.6 % of the steps (86.4 %
new pictures; verified on the unit). The batch is meant for a step (`ledger::target`) and its drawing is due by that
step's start (`record::Stage::Draw`, frozen at admission); the merge, at the start of the step, found it a few
milliseconds short of whole, and the step kept its picture while the batch showed one step later. The frame loop's
own work in a step is a few milliseconds of a 30.8 ms period (step 3.7 ms at 4 ch 1 µs), so there is room to wait.
Now, when the step's merge would bring nothing and the frame loop drew nothing new itself, while a batch due in the
step (its drawing due by the next step's start, or without a record) is still drawn, the frame loop waits for it on a
condition the batch rings once it is whole and published (`Pipe::await_due`), until it comes or the step's room ends
(`grace_until`): one flip (a vblank, a third of the step) at most, and early enough that the rest of the step, drawing
and showing the picture (their smoothed times without the wait) and 1 ms end one flip before the next step begins,
so the pacer never holds the next step for the picture's flip. It waits asleep: no drawing on the frame loop, no core
taken from the drawers or the acquisition thread, and the merge swaps the maps in as before. A batch meant for a later
step is not waited for, nor anything while every scan-out buffer is in use. The stand-in stays for one map when the
wait ends without the batch. Each wait is counted, with whether its batch came and the time waited, and logged at the
1st, 2nd, 4th, ... (`Ledger::merge_waited`). Rejected: a cheaper stand-in (the previous batch's maps or the newest
drawn without clearing), as it still draws on the frame loop per channel, shows a picture of one record between two
of a batch (the flicker the review named), and needs the rule that the record counts once kept across two
pictures; the stand-in only above a late share with CPU headroom, as it moves the cost rather than removing it;
drawing the last share first, as the barrier still waits for the slowest drawer. Changed: a step whose batch is due
shows it in that step when it comes within the step's room; the picture of such a step goes out up to one flip later.
Expected on the unit (assumed, not measured): 4 ch 1 µs late steps from 13.6 % to the share of batches whole later
than the room (one flip), records a second as with the stand-in on one map only. Proof: host tests
`ui/src/drawpipe/grant_tests.rs` (`the_merge_waits_one_flip_at_most_and_leaves_the_step_its_room`,
`a_batch_due_whose_last_share_is_drawn_after_the_step_began_shows_in_that_step`,
`the_merge_waits_for_a_due_batch_only_and_within_the_steps_room`) and `ui/src/drawpipe/tests/newest.rs`
(`a_batch_whole_after_its_step_began_shows_in_that_step`, two channels through the screen's step). Not verified on
hardware.

**3c PR 3: the planned fill and a live run with the real workers.** The board plans its fill against the screen's
steps (ADR 0088 decision 1): the admission froze the step a batch is meant for and the deadline of its source, worked
back from the board's own plan of the source (`plan::source`); the fill wait after the first record is now the time
left until that deadline, less one record at the fastest trigger, if that is shorter than the rule's 25 ms
(`plan::planned_fill_ms`, `Reservation::source_left_ns`, `Record::left_ns`). Never longer than the rule; the rule
without a target (no admission, no published step clock, as in the live run). The time left is measured when the
acquisition is called, before the wait for the first record, while the fill wait starts only after the first record:
a first record that comes late moves the read past the source deadline by that delay (still never more than 25 ms
after the first record), and a first record already complete when armed ahead loses up to one record period of fill.
Starting the deadline at the first record: step 3d (#998). The read and a slower trigger are not planned yet,
as in the source plan; the source then counts late, named. The live run has cases with the real
pipe (`board::dho::hw::liverun::workers`): the loop feeds the pipe itself, which the test holds without a worker thread
so that the loop draws every frame while it waits, on one thread and the same at every run; a step before each batch
merges what the barrier published. Each case checks that every frame fed is merged once and that the picture equals
each frame drawn alone (`draw_frame`, the reference adapter), and writes its steps and the sums of its picture to its
file, so `tools/compare-base.sh` compares the pictures the real workers publish against the base's (dense lines at
two channels, Dots, a sparse view). Changed: the fill of a batch with a target ends sooner where its step needs it.
Proof: host tests in `ui/src/board/dho/hw/grant_tests.rs` (replaced in step 3d) and
`ui/src/board/dho/hw/liverun/workers.rs::the_real_workers_publish_the_loop_s_batches_whole`. Not verified on hardware.

Left for 3c: Single and stopped records through the same publication.

### Step 3d: the locked cadence

On main after 3c the records of a picture changed from step to step (unit, CH1 100 kHz, 5 µs/div, Auto, 70k, minimum
persistence: on a DHO804 39.3 batch reads a second against 32.2 steps and a trace-pixel SD of 19.4 % with Dots On; on
a DHO924S with the counters of #1016 records a picture with a relative SD of 24.6 %, the least half the median; issue
#998). A batch's records are what the ring caught between its arm and
the end of its fill; the fill was 25 ms or less, planned when the acquisition was called, ended by the source's
deadline only when that was sooner, and never held, so a batch some 26 ms long ran free against the 31 ms step and the
3c merge showed 0, 1 or 2 batches of uneven size. Changed: timing.

- **One step a batch, or K a step.** The admission aims each batch at no step before the one after the batch before
  (`Ledger::step_for`), or K batches at a step where the board asks for K (below), and works its source's deadline
  back from the step's start by the drawing's lead smoothed by an eighth a batch, so the place of the read in the step
  does not follow the backlog's scatter. ADR 0088 decision 3 allows several batches a step; while it aims, the
  admission produces exactly K a step.
- **The source plan without the fill.** `pipe::Source` is one record and its measured read (`plan::ReadCost`, a
  record's share); the 25 ms fill is no longer planned in, as the fill ends at the deadline: with it every batch was
  aimed a step late. The read of the last batch in its place aimed a compressed batch, whose read (the play of every
  sample) is longer than a step, two steps ahead (Dots Auto on the unit: 13.8 pictures a second of 66 to 264 records).
- **The fill to the slot, planned at the first record.** The board takes the deadline once on its own clock when it
  calls the acquisition, and plans the fill when the first record is there (`seq::acquire_batch_planned`,
  `plan::planned_fill`): the time left less the measured read of the records in the ring, taken off as they come
  (`seq::Fill::end_us`), at least 4 ms, held when the ring is full sooner. Without a target, and for records of 25 ms
  or more, the rule as before. Where the grant bounds the batch the lock reads one grant a step (Dots On at the
  reference view with seven eighths of the workers' step: 844 records a second against 1,194 before).
- **The whole step for a locked batch.** A batch aimed at a step of its own is granted the workers' whole step
  (`ledger::LOCKED_SHARE`, against `STEP_SHARE`'s seven eighths for a batch not aimed): its fill and read run while
  the one before is drawn. The eighth moves to the board's slot, which ends the read that much before the workers'
  deadline (`ledger::way_ns`: the intake and the drawing's scatter).
- **A batch arms no more records than its read fits in the step** (`ReadCost::frames`, a ceiling only since the
  time-bounded fill below: the fill ends at its slot, so the records follow the trigger rate): the read a record as
  measured, after the way to the ring's start and the least fill, less what the last read ended past its slot. Dots Auto at the reference view armed every frame its plan allowed, some 70 records read for 31 ms: each read
  some 7 ms later than the one before until a step lost its batch, 13 % of the steps late (DHO924S, 2026-12-09).
- **A step shows the batches aimed at it.** A batch whole before the step it is meant for is held (`drawpipe/later.rs`,
  `Record::later`) and folded into the set for the screen by its step's merge; at the STOP, and without a step clock, at
  once. The STOP commits what is held after it waited for a publication in progress, whose batch may be held too; what
  is held after that (a batch whole after the STOP) is left out by the stopped steps (`Pipe::discard`), so RUN with
  the same view starts from new frames (ADR 0088 decision 7; before, such a batch showed in RUN's first picture, some
  29 steps late in a host probe). Where the batches are aimed, a late one is not stood in for by its newest record alone (`Ui::step_commit`): the
  step keeps its picture. On the DHO924S two batches a step (since dropped) without either showed Dots On pictures of 1
  to 102 records (2026-12-09): batches whole a step early, aimed with a lead larger than their drawing, merged with the
  step before, and the step they left empty stood in with one record. Before its step's merge means before the merge
  has released (`Mail::released`), decided under the mail's lock, not against the step clock: a step begins before its
  merge, so a batch for the next step whole in between went to the screen at once and into this step's picture. With
  the held step the board reads a batch a step ahead, so it is whole about then; the DHO924S (`850a67c8e`,
  `d131f0cf3`) showed Dots Auto at the reference view with 1.5 % of its pictures of two steps' batches (100 records
  against 50) and as many steps without a new one.
- **K equal batches a step, shown together or not at all** (the owner's choice of 2026-12-09; `ReadCost::split`,
  `Ask::per_step`, `drawpipe/later.rs`). A step takes K batches (1 to 3), each a K-th of a step apart
  (`Ledger::step_for`: the i-th of K is due (K - 1 - i) K-ths of a step earlier) and granted a K-th of the workers'
  step (`ledger::locked_share`). The merge folds a step's sets only once all K are whole (a count per target). A later
  batch of a step joins it even where its own target is the step after (the step's K shown together a step late); a
  step whose others never come (cancelled, aimed further on) is left out two steps after it, its records counted as not
  taken by the screen, never shown in a newer step's picture. The way's samples (from the read before to the fill and
  to the ring's start) are taken only between two reads of the same settings at most a step apart
  (`ReadCost::since_read`): one across a STOP, a pause of the trigger or a change of settings set the batches to their
  legal minimum for up to a second in a host probe.
- **K and R cut once per settings** (`b00b5d6d9` to `2cd768705`; replaced by the time-bounded fill below, which
  removed `ReadCost::cut`: what follows is that design's record). A count chosen anew for every batch from the
  last read's lateness and twice the deviation of the read (`f6d54bbd3`) gave the DHO924S pictures of 17 to 53 records
  at the reference view (SD 8.2 % on time, late 4.6 %; Dots Auto SD 7.1 %): K flipped on near ties, leaving steps short
  of their second batch, and R followed each read. After eight clean held reads, with the way, the ring and a grant
  measured, the board cuts K and R once: each of K batches arms the records whose mean read and whose way (ring, then
  read, measured by `Slot::read_done`, the HAL telling the frames in the ring at each look) fit its K-th of the step
  with a thirty-second to spare, at most a K-th of what the workers were measured to grant a step (a grant aimed at a
  step and armed ahead or in the place of one, short of its ask, until a grant of as many or more:
  `ReadCost::grant`); K above one only for an eighth more records. A grant that does not measure the workers (a new
  view's first, before any cost: their legal minimum; a fresh arm's, less what they still have to claim) bounds and
  lowers nothing: as the most granted since such a grant, the bound stayed at the 4 MB plan the batches before the cut
  ask for, and `6071f7813` cut 1 ch 1 us/div to 128 records a step on the DHO924S after 1 ch 5 ns/div (177 after a
  SINGLE, whose new settings started the measures afresh). R
  then only moves down: by a short grant, or by four reads of R records a quarter step past their slot within the first
  32 reads after the cut (a read short of R waited for a trigger that paused, and is not counted). A new view of the
  workers (`Workers::view_gen`: measurements, the zoom, another mapping, with the settings the same) cuts anew from the
  measures and the next grant, so a cut lowered by a short grant under one view does not stay low under the next; the
  view of a steady run kept its generation and its cut. Before the cut a batch kept the 4 MB plan; once cut it could
  arm up to the frame ring (`plan::lifted`, the read split into reads of `bus::MAX_READ`), so 1 ch 1 us/div was no
  longer bound to some 140 records a step. A cut batch kept its count: its fill waited past its slot until the ring
  held R (`seq::Fill::full_us`, which the board no longer sets), and every held read, past the slot too, was a sample
  of the read's cost. Now an aimed batch arms up to the frame ring from its first read, and its fill ends at its slot
  whatever the ring holds (below).
- **One held step** (`plan::HELD_STEPS`, `plan::held_source`). The source of an aimed batch is planned a step longer and
  the board reads it a step before the workers' deadline: its slot is where it was, its picture one step (30.8 ms)
  later, and a read or drawing late by less than a step still makes its picture. A switch of one constant; without it
  the cut needs some 6 to 8 % more spare for late below 1 %. The pipe holds a batch's sets up to three steps ahead
  (`later::HELD`): a batch is whole a step and more ahead and held from then, the next step's and at times the one
  after it too.
- **What the model of the unit gives.** An offline model (one acquisition thread against 32.5 Hz steps, the board's
  cost and aim ported, the read's and drawing's scatter fitted to `f6d54bbd3`, cad8 and main; 24 runs of 20 s a view):
  every picture the same count, late at most 0.3 %; the reference view Dots On 33 a picture (-12 % against main), Dots
  Auto 53 (-7 %), 1 ch 1 us/div Auto 196 (-5.8 %), Dots 171 (the workers' grant less a sixteenth, -6.2 %); without the
  held step 13 to 17 % of the steps late. A fill bounded by time alone (the count following the trigger, the fork's
  rule) gave pictures 7 to 10 % apart (SD) at 1 ch 1 us/div Auto and the reference view; with the fork's 75 % budget
  as its ceiling, the same count each picture but 17 to 25 % below main, late 1 to 2 % without the held step. In
  `cadence_tests.rs` (the board's real cost and aim): the reference view 34 to 37 a picture, 1 ch 1 us/div Auto 197 to
  211, Dots 171, every picture the same, none late. Verified on the unit (DHO924S, `6071f7813`): the reference view
  Dots On 30 and Dots Auto 47 records in every picture (SD 0, late 0). The rates of `e90140c37` to `4871476fb` at
  1 ch and 4 ch 1 us/div (+2 to +22 % against main) were measured with the lock left off from 1 ch 5 ns/div on;
  locked (`6071f7813`), 1 ch 1 us/div Dots read 4,168 records a second against main's 5,923 (-30 %), Auto 4,127
  against 6,763 (-39 %), 4 ch 1 us/div Dots -14 % and Auto -16 %, every picture even and none late. Not verified on
  hardware: STOP/RUN, Single, a trigger that stops and comes back, view changes that keep the settings.
- **The lock off where it costs records without evening the pictures** (`ReadCost::split`, K 0: `admit` gives no source,
  so the batch is not aimed and its fill is the rule's). Decided once for the settings after eight held reads, where one
  batch a step stays the choice and either its batches hold fewer than four records on the mean, decided without the
  way and the ring, which such a view rarely measures within a step (1 ch 1 ms/div at 100 k, a record every 16 ms: 9 %
  fewer records a second locked on the DHO924S; the gate view, some three a step: 7.8 % of its steps late against
  main's 0.2 %), or the
  workers' grant bounds the batch and its read takes less than a quarter of the step (1 ch 5 ns/div: 9 % fewer locked).
  4 ch 1 us/div (its read half the step), 1 ch 1 us/div and the reference view are not left off by it. Once
  off, no held read measures the settings again, so the choice does not flap; new settings decide anew, as the choice
  holds for its settings only (`ReadCost::off_for`): no held read of theirs would reset it, and on `4871476fb` every
  view after the first one left off ran unlocked until oos-ui restarted (1 ch 1 us/div after 1 ch 5 ns/div on the
  DHO924S showed the scatter of main's one or two batches a step). Logged once for each such settings on the unit
  (`the locked cadence is off for these settings`). In the model the views it leaves unlocked read as main within 3 %.
  The 5 ns/div criterion is empirical: the model does not show that view's loss. A separate commit, which the owner can
  drop.
- **The fill's time sets the records, one batch a step** (the fork's time-bounded fill, v0.2.2 `pacing/fill.rs`,
  `read_plan.rs`; the owner's choice of 2026-12-09: parity of rates with the fork and main first). This replaces the
  count fixed for the settings (K batches of R records, cut once after `SETTLE` reads and only lowered, with the
  economic fallback `KEPT_100`/`DENSE` on top) of `6071f7813` to `2cd768705`. That cut kept every picture of the
  reference view the same (SD 0 on the DHO924S) but read 1 ch 1 us/div Dots at 4,833 records a second against main's
  5,923 (-18.4 %), Auto 5,173 against 6,763 (-23.5 %), 4 ch 1 us/div -4.6 and -7.5 %: the cut was 149 and 159 records a
  step where main reads 182 and 208, and the fallback, weighing it against the workers' grant measured under the lock,
  never turned it off. Now (`ReadCost::split`, `ReadCost::frames`, `plan::lifted`): one batch a step (K 1; the
  drawing side's K-join stays, inert); its fill ends at its slot (`planned_fill`, `seq::Fill::end_us`, the read of
  the records in the ring taken off as they come), whatever the ring holds then, so the records follow the trigger
  rate; an aimed batch arms up to the frame ring, 1000 per ratio and `LOCKED_BYTES` (three reads of `bus::MAX_READ`),
  not the 4 MB of one read, within a ceiling of what the step fits after the way to the ring (the ring's fill and the
  read at their means a record, less the last read's lateness) and within the workers' grant (`LOCKED_SHARE` kept at
  the whole step: the fork's 36 %, or three quarters, with our measured costs cut 1 ch 1 us/div below main in the
  cadence model). A short batch (deep records, at most four a read) keeps its plan. The lock-off rule for few records
  a batch and for a short read the workers bound (1 ch 5 ns/div, 1 ch 1 ms/div, the gate view) stays, per settings.
  In the cadence model (`cadence_tests.rs`, `the_time_bounded_fill_reads_main_s_records_a_second`): 1 ch 1 us/div
  Auto some 212 a step (+2 % against main's model), Dots 182 (the workers'), 4 ch 1 us/div 145 (+7 %), the reference
  view 37 (+1 %), one read a step, none late or kept; pictures within 1 % (SD) at 1 us/div, at the reference view
  within some 3 % (one record of 37), so its counter gate (SD < 1 %) may fail there, which the owner no longer requires.

  Expected per view (the model, not yet measured on the unit with this change):

  | View | Records a step | Lock | Why |
  |---|---|---|---|
  | reference view, 5 us/div 70 k, Dots On and Auto | some 37 and 50, following the trigger | on | the fill's time |
  | 1 ch 5 ns/div | some 450 | off | the workers bound it, its read short |
  | 1 ch 1 us/div Auto | some 210 (main 208) | on | the fill's time, the lift past 4 MB |
  | 1 ch 1 us/div Dots | the workers' grant, some 180 (main 182) | on | the grant |
  | 4 ch 1 us/div Dots and Auto | the workers' grant (main 124 and 112) | on | the grant |
  | 1 ch 1 ms/div 100 k, the gate view | 1 to 3 | off | under four records a batch |

  Host tests: `ui/src/board/dho/hw/grant_tests.rs` (`a_locked_batch_reads_at_its_slot_what_the_ring_holds`,
  `a_batch_arms_no_more_records_than_its_way_ring_and_read_fit_in_the_step`,
  `one_batch_a_step_whose_ceiling_follows_the_measures`, `an_aimed_batch_arms_past_the_4_mb_plan`,
  `a_locked_batch_is_bound_by_the_frame_ring_not_by_one_read`), `cadence_tests.rs`
  (`the_time_bounded_fill_reads_main_s_records_a_second`).
- **The lock per view by its rate** ([ADR 0115](adr/code/0115-the-locked-cadence-stays-on-for-a-view-only-where-it-reads-as-many-records-as-the-free-run.md),
  proposed; `ReadCost::split`, `ReadCost::read_end`, `plan::Trial`). Measured on 2026-12-10 against main before the
  lock, the time-bounded fill read fewer records a second wherever a step's batch is bound below what the free run
  reads back to back: on a DHO804 1 ch 200 ns/div -42 %, 4 ch 1 us/div High Res -30 %, plain, Peak, with
  measurements and again -16 to -17 %, 4 ch 10 us/div -15 %; on the DHO924S 1 ch 5 ns/div -8.8 %, 1 ch 1 us/div Dots
  On -16.9 %, 4 ch 1 us/div Dots -8.9 % and Auto -17.4 %. Gains: the DHO804's 1 ch 5 ns to 10 us/div (+6 to +14 %),
  the DHO924S's 1 ch 1 us/div Auto under live compression (+15.5 %). Cause: one batch a step, its fill held to the
  slot after a ring full sooner (the grant, the frame ring or 1000 per ratio bound the batch), leaves the rest of the
  step idle; the free run reads the next batch at once. The fork's fill (v0.2.2, `pacing/fill.rs`) is planned to a
  slot too but never held: a full ring ends it, and a batch that does not fit a frame runs back to back at the least
  fill. The two proxies above missed most of these views, and 4 ch 1 us/div lost on both units while the cadence model
  has it gaining. So, after the proxies, every other view runs a trial once for its settings: a window of at least
  half a second (`TRIAL_US`) and eight reads locked, then one with the lock off, each counting the records the intake
  gives the screen after its checks (`ReadCost::trial_read` from `batch::Left::given`: frames 0 and 1 as the edge
  checks and the rule of #5 left them out, so the free run's smaller batches are not favoured) from its third batch
  on (`TRIAL_LEAD`: the batches admitted before the switch), starting again after a gap of more than 0.2 s between
  two batches (`TRIAL_GAP_US`: a STOP, a pause of the trigger); the free run's late pictures are counted until 0.1 s
  after its window (`TRIAL_DRAIN_US`), when the screen has counted the steps its last batches make late.
  The lock stays where it
  reads at least 97 % of the free run's records a second (`LOCK_KEEPS`, the 3 % agreed per view), or where the free
  window shows more late pictures (`stages::Pictures::late_of`, the count of `:SYSTem:PIPeline:PICTures?`) than one,
  or than 2 % of its steps from fifty steps on (`LATE_MOST`; in a half-second window: at most one late picture; 4 ch
  10 us/div on the DHO924S went free on rate alone, 752 records a
  second against 670, with 33.9 % of its pictures late); logged with both rates (`the locked cadence is on/off for
  these settings`). A trial that keeps the lock on its rate, its free window on time, is run once more two seconds
  later (`TRIAL_AGAIN_US`, #1216), and the lock stays only where that one keeps it too: one pair of windows kept it in
  6 of 40 visits of the 4 ch 1 us/div views and 2 ch 1 us/div on the DHO924S after #1213, which then read 10 to 24 %
  fewer records a second than the free visits. In the cadence model: Dots Auto at the reference view
  (#1016's and the DHO924S's), the view the workers bound and 4 ch 10 us/div go free and read as main within 3 % (4 to
  13 % fewer locked); the reference view Dots On, 1 ch 1 us/div Auto and Dots, 4 ch 1 us/div and the author's view
  stay locked after their trial, one even batch a step, none late. Which views go free on a unit is the unit's
  measure. Expected on the units (assumed, not yet measured): the views listed as losing above back to their rate
  before the lock, their late steps and the scatter of their pictures as then (0.8 to 1 % late at 4 ch 1 us/div), the
  gaining ones as now. The trial runs again for every new stamp, so also after each RUN that follows a STOP (#1086),
  some 1.3 s with its free half on main's old path; keeping the decision across such a RUN is left to a follow-up.
  Host tests: `cadence_tests.rs`
  (`the_lock_stays_only_where_it_reads_as_many_records_as_the_free_run`), `grant_tests.rs`
  (`the_lock_s_trial_keeps_it_only_where_it_reads_as_many_records_as_the_free_run`). Not verified on hardware.
- **Batches read back to back, aimed at the step their own read makes** (`acq.flow`, ADR 0121; on by default since ADR
  0122, `acq.flow = off` the way back): where the lock is on and the read bounds a batch (not the workers' grant, not
  its plan), the fill is not held, the batch arms what fits fifteen sixteenths of a step, the next one is armed right
  after the read (the live compression's too, in the Auto sweep) and the workers aim each at the step its read makes,
  two at times at one step (`Ledger::step_shared`), a quarter of a step to spare. The fork's cadence with the aim kept:
  4 ch 10 us/div 884 to 895 records a second on the DHO924S over five sessions against 752 to 765 locked and the fork's
  887, pictures of one batch or two, none late (verified on the unit, 2026-12-11, `bench/gate.py`). Host tests:
  `cadence_tests.rs` (`batches_read_back_to_back_fill_every_step_and_read_more`), `grant_tests.rs`
  (`a_batch_read_back_to_back_fits_fifteen_sixteenths_of_a_step_and_is_aimed_by_its_own_read`,
  `a_batch_read_back_to_back_may_share_the_step_of_the_one_before`,
  `a_batch_read_back_to_back_is_aimed_at_its_own_step_through_the_admission`), `liverun/flow.rs`
  (`compressed_batches_armed_ahead_keep_the_stop_exact`, `a_stop_with_new_settings_reads_no_batch_of_them`,
  `flow_is_on_by_default_and_arms_a_compressed_batch_ahead_only_once_its_ring_is_read`).
- **A line a second of the held fills and reads, for a unit's measurement** (`acq.cadence_log = on` in system.conf or
  `OOS_CADENCE_LOG=1`, off by default; `hw/cadence_log.rs`): the held reads of the last second under one setting and
  their records a read, whether the lock is on, and the means of the fill from the first record, the read after it, the
  read planned for those records (`ReadCost::plan`), the time left to the slot when the read ended (over the reads that
  ended by it), how far reads ended past it (over those that did) and how many, and the time from the read before to the
  fill and to the ring's start (over the reads that had one of the same settings within a step). It is how the slack of
  a locked step is measured (verified on the unit, 4 ch 10 us/div on the DHO924S, 2026-12-10: one read a step of some 24
  records, 29 ms of the 30.8 ms step by `:SYSTem:PIPeline:STAGes?`, the lock's free window 816-830 records a second
  against 742-754 locked, its pictures late). It changes nothing it logs (host tests: `cadence_log::tests`). A line
  from the unit at 4 ch 10 us/div (verified on the unit, 2026-12-11), on standard error; all times in us, `-` where no
  read had the value, the lock `deciding` (its trial under new settings runs), `off` or `on`:

  ```
  oos-ui hw: cadence: 34 held reads in 1015 ms, 23.9 records a read, lock on; means in us: fill 4879 read 23061 planned 23263 left to the slot 207 late 5237 (8 reads), from the read before to the fill 2835 and to the ring 2602
  ```

- **The acquisition thread draws in a held fill only where a frame fits the time left** (`plan::helps`, the HAL
  telling the time left at each look at the ring), and hands that on as soon as none fits, so its read keeps its slot
  and the batch before is published without waiting for the next read (the reference's thread never draws). A locked
  grant counts that drawing: the thread's time for a batch in a step less the read of the records granted
  (`Ask::help_ns`).

Proof: host tests `hal/tests/idle_during_ring_fill.rs`
(`a_planned_fill_is_asked_at_the_first_record_and_a_held_one_reads_at_its_time`), `ui/src/board/dho/hw/grant_tests.rs`
(`the_fill_ends_at_the_batch_s_slot_on_the_unit_s_clock`: the workers' `Record` on a frozen step clock, the simulated
unit's own clock, a late first record, a full ring held, a deadline past;
`the_planned_fill_is_what_is_left_to_the_slot`, `the_read_cost_follows_the_reads_of_its_settings`),
`ui/src/drawpipe/grant_tests.rs` (`each_step_is_meant_for_one_batch_and_the_lead_is_smoothed`,
`the_source_time_is_the_first_record_and_the_read`), and the cadence model `ui/src/board/dho/hw/cadence_tests.rs` (the
unit's view with the board's fill plan and the ledger's aim on one virtual clock, twelve trigger phases: one read a
step, 28.7 records a picture, relative SD 1.6 %, least 97 % of the median, none late, doubled or kept; the fill before:
1.6 reads a step, every other picture of two batches, SD 10 %). Expected on the unit (assumed, not measured): reads a
second equal to steps a second, records a picture with a relative SD of a few percent (the trigger's quantization: one
record in 28) and no picture below 90 % of the median, late below 1 % in Dots On and Auto. Not verified on hardware.

Left for 3d: the time-bounded fill's records a second and its pictures measured on the unit against main's (the
cadence model gives -0 to +7 %, the table above; not yet measured); a reservation cancelled after its aim keeps its step (the next batch is meant for the step after it: one picture kept
after a change of settings); `STEP_SHARE` revisited with unit data.

### Step 4: shared column pass over codes

Two pull requests. **4 PR 1: one near rule for every consumer of a capture.** With AC or LF-reject trigger coupling the
comparators decide on the filtered signal, so a crossing of the software level far from the hardware point is not the
one the hardware fired on. The workers' refinement (`refine::refine_edge`) already searched only the near window then;
the record path (`wave::edge_near`, used by `to_record`, the sparse path and the record read again at STOP) still
searched half a screen, so one capture could be drawn at the hardware point and recorded, measured and kept at STOP at a
crossing up to half a screen away. Both now take the same rule (`EdgeSeek::near`, `wave::trig_filtered`): the near
window alone, and the hardware point without an edge there. The window is one too (`wave::near_col`): 16 screen columns
plus 64 samples, the columns counted over the panel's width whatever each consumer smooths to and whatever the size of
the workers' map; counted in the record's 3600 points it was about a third as wide, and a crossing between the two was
drawn but not recorded, so STOP moved the trace. The raw screen window of a deep record searches the near window alone
as well, whatever the coupling. DC and HF reject keep the search over half a screen. The rule was prepared by ichnograph
on `prep/r51a-near-edge`. Changed: with AC or LF-reject coupling a record without a crossing near the hardware point
keeps that point, as its picture does; the workers' near window no longer follows the size of their map (zoom, split
windows). Proof: host tests
`ui/src/drawpipe/tests/near.rs::the_workers_and_the_record_path_take_one_origin_for_a_dense_frame` (the workers and the
record path within one column of each other on a dense frame drawn 1024 and 970 columns wide, crossings 270, 810 and
1100 samples out taken by both, the latter two beyond the record's old window; the far crossing taken by neither),
`ui/src/sparse.rs::tests::filtered_coupling_takes_the_edge_near_the_hardware_point`,
`ui/src/wave/record.rs::tests::a_deep_raw_window_searches_near_the_hardware_point_only` and
`ui/src/ui/stop_tests.rs::stop_keeps_the_hardware_point_of_an_ac_record_without_a_near_edge`. Not verified on hardware.
The smoothing of the two searches stays as it is (the workers smooth to a column, the record path to one of its 3600
points); one refinement for every consumer is the open question below.

**4 PR 2: one walk over the codes for all channels.** The workers drew a frame from its read-out words one channel at a
time (`deposit_codes`), each walk reading every group of the read-out; so frames of three or four channels (four words a
group) were decoded to f32 first (`CODES_MAX_STRIDE`, 0.95x the decode path on the host). Now one walk over the columns
reads each column's groups once and takes the extremes of every word of a group at once (the kernel `lane_extremes`: the
portable reference in `oos_dsp::kernels`, NEON ld1/ld2/ld4 on the board, ADR 0083); each channel then projects its two
extremes and its join with its own vertical mapping (`fastdraw::deposit_lanes`). The column geometry is the one of
`spans`, shared because the channels of a frame have one horizontal mapping; where they do not share it, their words, or
their count of samples, and where one channel is drawn alone, each channel takes its own walk as before. The stride gate
is gone: three and four channels are drawn from the codes too. Behaviour: unchanged (pictures and trigger statistics
equal to decoding first). Proof: host tests `fastdraw::whole::tests::one_walk_draws_every_channel_as_it_draws_alone`
(strides 1 to 4, every and every other channel, negative scales, the fallbacks),
`board::dho::kernels::tests::lane_extremes_equals_its_reference_bit_for_bit`,
`drawpipe::tests::batch_picture_from_the_codes_equals_each_frame_drawn` (now with four channels through the workers) and
`drawpipe::tests::drawing_from_the_codes_equals_drawing_the_decoded_frame`; `tools/compare-base.sh` equal. Host timing
(`perf_guard_codes_per_frame`, per frame against decode and draw): four channels 0.68 of decode and draw (30,000 points,
70 against 103 us), three channels 0.74; one channel and CH1+CH2 as on the base (0.70 and 0.78; 0.75), CH1+CH3 0.77
against 0.82 on the base. The NEON kernel is one more `unsafe` block in `ui` (`tools/ratchet.txt` 63 to 64, for the
maintainer to accept): going through `word_extremes` once per word instead was 0.90 at two channels, and sharing one
vector loop with `word_extremes` cost one channel about 7 %. Not verified on hardware.

Left for later steps: the Dots, per-frame measurements and zoom gates (steps 7 to 9), frames under 64 kB
(`CODES_MIN_BYTES`, decoding first was as fast on the host), and one trigger refinement for every consumer (open
question below).

### Step 5: the dirty fold

**5 PR 1: the folds go over the rows drawn.** Every fold of the drawers went over every block of a map: a drawer's set
moved into its batch's (`stage`), a whole batch into the set for the screen (`publish`), the bands put together at the
barrier (`Bands::gather`: an add and a clear pass a band row), the merge's add under timed or infinite persistence, and
the clear of a set for reuse (`Acc::reset`). Blocks without counts were only read, but read they were: 970 x 448 counts
a map, four maps at four channels, the zoom's too, several times a batch. Now each map of a set and of a band keeps the
rows that may hold counts (`drawpipe::fold::Rows`, eight bytes a map, no further scratch), widened by every drawing: the
line kernels return the rows they added to (`fastdraw::deposit`, `deposit_lanes`, `deposit_lanes_band`: the rows of
their spans); the Dots from the codes take the rows of each channel's extremes (`fold::dots_rows`: one vector pass over
the read-out for all channels, `lane_extremes`; the mapping and the row of a volt are monotone, so every sample's row
lies between). The folds, the merge's add, the bands put together (one pass a row now, add and clear together) and the
clear go over those rows only, the blocks within them as before (`maps`), counted from the map's start so a merge adds
the same pixels (`Merged::px`). Where the rows are not known the map counts as dirty in every row: the record and sparse
paths, the decoded Dots and pairs, and the screen's picture a merge under minimum persistence gives back (the frame loop
draws into it too), which is cleared whole as before. Behaviour: unchanged (pictures, statistics and the merge's pixel
count; a map is zero outside its rows). Proof: host tests `ui/src/drawpipe/tests/dirty.rs`
(`the_drawing_reports_the_rows_it_adds_to`: the lines from the codes and decoded report exactly the rows with counts,
the Dots from the codes those of their extremes, the other ways every row, 1, 2 and 4 channels, two picture sizes,
small, noisy and clipped signals; `a_reused_set_carries_no_counts_of_the_batches_before`: batches whose traces move
between rows, the helper alone and 2 and 4 workers, lines and Dots in bands, with and without the zoom,
minimum and infinite persistence, a count of the frame loop's own in the screen's picture: every picture that of
`draw_frame` on its frames; `a_view_change_a_stop_and_the_average_leave_no_counts_behind`), the existing picture tests
and `tools/compare-base.sh` equal. Host timing (`perf_guard_dirty_fold`, a set added into another and cleared, four
channels 970 x 448): a sparse trace (6 % of the rows) 0.11 of every block, a sine over a quarter of the rows 0.37, a
clipped noisy trace over every row 0.99 (the worst case costs what it did). The Dots' rows bound costs 4 to 9 % of the
Dots drawn from the codes (`perf_guard_dots_rows_bound`; `perf_guard_dots_codes_per_frame` noisy 0.71 to 0.87 of decode
and draw, 0.68 to 0.88 on the base, same host); tracking the rows sample by sample in the Dots loop instead cost noisy
Dots at four channels a third more. Expected on the unit (assumed, not measured): fewer worker and acquisition-thread
milliseconds a batch where the traces cover part of the picture, most at four channels (4 ch 1 us, 4 ch 10 us) and in
the band gather at the barrier (1 ch 1 us, 1 ch 10 us); with Dots on one channel the bound's pass may cost about what
the folds save. Not verified on hardware.

The sparse and record paths report their rows too: `wave::draw_trace` (under `Phosphor::draw_ex`, which the sparse
path `sparse::draw_rows` and the record path of `drawpipe::draw_rows` draw each channel with) returns the rows of the
spans it added to, two compares a span. Before, a sparse frame made every row of its channels' maps dirty, so at 5 ns
to 200 ns/div, at High res and in Peak below the full rate every fold of a batch went over whole maps again: four at
four channels, once for each drawer that staged a set and once more for the publication, on the drawers' cores and
outside the cost a record is granted by (`Cost`). The bench's channels 2 to 4 carry no signal, so their traces cover a
few rows. Behaviour: unchanged (the same pixels; a map is still zero outside its rows). Proof: host tests
`the_drawing_reports_the_rows_it_adds_to` (a sparse view now reports exactly the rows with counts) and
`sparse_and_record_frames_fold_only_the_rows_they_drew` (four channels at 5 ns/div, lines, Dots and High res, traces
moving between batches, the helper alone and 2 and 4 workers: the rows reported are those drawn and every picture is
that of `draw_frame` on its frames), and `tools/compare-base.sh` equal. Expected on the unit (assumed, not measured):
more records a second and fewer late steps at 4 ch 5 ns and 4 ch 200 ns, less at one channel. Not verified on
hardware.

Left for step 5: the clear of the screen's picture given back by a merge under minimum persistence (the frame loop's
own drawing into it is not tracked), and the difference planes (`oos_dsp::columns::fold`, #856) on the drawers'
bands, which would make a band's writes two entries a column: a later PR, its overflow bound counted across every
batch that shares a plane.

### Step 6: bands of one picture

**6 PR 1: band geometry in global columns.** A band of columns drawn on its own must give the whole picture's columns
bit for bit, so that bands put side by side are the picture. The column pass (`oos_dsp::columns::band_spans`, the
reference, and the renderer's `fastdraw::whole::deposit_lanes_band`) takes the band as a range of global columns: the
sample boundaries come from one function, `Projection::column_edge`, evaluated at the global column, and the reached
columns from `Projection::reached`; only the store is band-local. A band drawn with the projection shifted by its first
column rounds its boundaries on its own and moves a sample to the next column (ichnograph's case: two samples, 2.03
columns a sample, `x0` -0.03, bands `[0, 1)` and `[1, 3)`; (2 + 0.03) / 2.03 is 1, (1 + 1.03) / 2.03 is
1.0000000000000002). The renderer's `Map` is the reference's `Projection`, so both share the boundary. Behaviour:
unchanged (the whole picture is the band `0..width`). Proof: host tests
`dsp/tests/dots_bands.rs` (ichnograph's regression on the Dots, and band composition of the Dots against
`columns::deposit_dots`), `columns::tests::bands_put_together_give_the_whole_picture` (every cut into two bands and
quarters: rows and sample ranges equal `column_spans`),
`fastdraw::whole::tests::bands_put_together_are_the_whole_picture` (the one walk and the per-channel fallback, strides 1, 2 and 4) and `tools/compare-base.sh` equal. The Dots kernels keep
their own walk until step 7 moves them onto `column_edge`.

**6 PR 2: the workers draw a batch into one picture in bands.** On the codes route (`draw_frame_codes`: large frames,
lines, no per-frame measurements, no zoom) a drawer no longer draws the frames it claims into a full picture of its
own. A batch has one picture in bands of at most 243 columns (`drawpipe::bands`; four across 970 columns), made by
the first drawer that draws one of its frames and charged once as a contribution. A drawer refines a frame once (the
trigger, its statistics), then draws its lanes into every band in turn (`deposit_lanes_band`), each band under its own
lock, from a band of its own on (worker `k` from band `k`, the acquisition thread's helper after the workers), taking
a band another drawer holds after the others. At the barrier the bands are put together into one set for the screen
and kept for the next batch. The other routes (decoding first: Dots, measurements, zoom, sparse frames, small frames)
still draw into the drawer's own set, taken only when a frame needs it. So the memory a batch is drawn into on the
codes route is one picture whatever the number of drawers. Behaviour: unchanged (pictures and trigger statistics; the
trigger offset sums in another order, as with several workers before). Proof: host tests
`drawpipe::tests::bands::a_batch_in_bands_is_one_picture_whoever_draws_it` (the helper alone and 1, 2 and 4 workers,
one, two and four channels: pictures and statistics equal `draw_frame` on every frame, one picture a batch and no
drawer's own set, every charge back; Dots took no bands until step 7 PR 2), `the_bands_cover_the_picture`, the existing
codes-route and barrier tests, `tools/compare-base.sh` equal. Not verified on hardware: the gain on the little cores,
the lock contention between drawers and the tails of a band pass are for the unit run. Open: how a record covering only
part of the screen balances across bands (the bands it does not reach cost a lock and a check each); the Dots join the
bands in step 7, the measurements and the zoom in steps 8 and 9, and the difference planes of step 5 would make a band's
writes two entries a column.

With step 7 PR 1 and step 8 PR 1, Dots and the frames of a view with per-frame measurements take the codes route too,
first into the drawer's own set. Step 7 PR 2 moves the Dots into the bands; the measurements fold there later.

**6 PR 3: a frame draws only into the bands it reaches.** A drawer took the lock of every band for every frame and
entered the kernel there, also for a record covering only part of the picture (the open point of PR 2). Now each lane
on is projected once into global columns (`Map::reached`, the columns the kernels walk), its columns are turned into a
range of bands, and the ranges of the lanes are merged into one union (`Picture::band_indices`, four ranges on the
stack); the drawer walks that union in its rotated order from its own band, a band another drawer holds still after
the others. A lane without samples or with a non-positive `x_per_sample` reaches no band. On 970 columns a record
reaching one, two or four bands takes 1, 2 or 4 locks (4 each before); a record over the whole width takes the same
bands in the same order as before. A Dots band the frame does not reach no longer keeps the frame's rows (step 7 PR
2), as it holds no counts. Behaviour: unchanged (pictures and trigger statistics). Proof: host tests
`drawpipe::tests::bands::partial_records_visit_only_reached_bands` (records over one, two and four bands, left of,
right of and on band boundaries, lanes reaching different bands; lines and Dots, every start band: the band order and
the gathered picture equal to `deposit_lanes` and `deposit_dots_codes` over the whole width),
`a_record_visits_the_bands_its_columns_overlap` (every half column from -1050 to 1000, pictures of one, two and four
bands), `tools/compare-base.sh` equal. Not verified on hardware: the rate on the unit.

### Step 7: Dots from the codes

The stock-first item 7, ahead of steps 5 and 6 (order 4, 7, 5, 6): Dots are drawn on the workers from the read-out
words, apart from the bands of step 6, into the whole-picture maps of today.

**7 PR 1: the Dots gate.** A Dots view decoded every frame to f32 before its workers drew it (`codes_route` refused
Dots). Now `draw_frame_codes` draws Dots from the words too (`fastdraw::deposit_dots_codes`), at any frame size (lines
keep `CODES_MIN_BYTES`). The row of a sample comes from a table of the rows of all 65,536 codes under the channel's
scale and vertical mapping (`row_table`), so a sample costs one load instead of its conversion, a store and a load of
the f32 copy and its projection. The table is the expression `deposit_dots` evaluates, `round(volt(code) * y_per_volt +
y0)`, and is filled by halving the code range: the board's mapping is monotone (`fastdraw::Codes`), so where two codes
take one row (or fall off the map on one side) the codes between them do too; without a finite scale or mapping every
code is evaluated. Each worker thread keeps the tables of its last eight channels and views (128 KiB each, 1 MiB in all:
four channels with the zoom on, whose picture has its own height, step 9); a new view builds its own once per thread.
The columns, the runs of repeated rows and the single adds are those of `deposit_dots`, with the read-out's strides 1
to 4 as constants; unaligned words, other strides and maps higher than a table row holds take one add per sample. A
per-column conversion through the board's decode loop instead was 1.3 to 2.1 times decode and draw on the host.
Behaviour: unchanged (pictures and trigger statistics equal to decoding first). Proof: host tests
`fastdraw::whole::tests::dots_from_the_codes_equal_the_portable_reference_and_the_decoded_channel` (strides 1 to 4,
short last groups, both scale signs, aligned and unaligned words, half-row edges, clipped codes, saturating weights,
against `oos_dsp::columns::deposit_dots` and `deposit_dots` of the decoded channel),
`fastdraw::whole::tests::a_row_table_puts_every_code_on_the_row_of_its_volts` (all 65,536 codes under 28 scales and
mappings, a flat and an overflowing one, a NaN scale, tables reused across views),
`drawpipe::tests::dots::dots_from_the_codes_equal_dots_of_the_decoded_frame` (1, 2 and 4 channels, the bench's 200 ns
and 1 us views and deep frames, noisy, flat, square and clipped signals, three trigger set-ups; the codes path must
take every frame) and `drawpipe::tests::dots::the_workers_draw_dots_from_the_codes_without_decoding` (no frame of a
Dots view decoded, the batch picture equal to each frame drawn); `tools/compare-base.sh` equal. Host timing
(`perf_guard_dots_codes_per_frame`, per frame against decode and draw): a noisy signal 0.61 to 0.89 (1 channel 2,512
points 0.89, 12,512 points 0.71, 100,000 points 0.67; four channels 3,128 points 0.76, 30,000 points 0.61); flat,
square and clipped signals, whose rows repeat, 0.57 to 1.12. Not verified on hardware.

**7 PR 2: Dots in the batch bands.** Dots on the codes route drew into the drawer's own set, a whole picture per
drawer. Now they go into the batch's bands as the lines do (`bands::Bands::draw` with `dots`), main and zoom alike: a
band takes the samples of its global columns (`fastdraw::deposit_dots_codes_band`), each column's samples found from
its own edge (`dots_walk` over a column range), so bands that partition the width put together are
`deposit_dots_codes` over it, pixel for pixel. The rows a frame's Dots can take are worked out once a frame
(`fold::dots_rows`), not once a band, so every band keeps the rows of the whole frame, also a band its samples do not
reach (lines keep a band's own rows): the barrier then reads those rows of that band, which hold no counts. The memory
a batch of Dots is drawn into is one picture whatever the number of drawers, charged once. Cost a frame: the samples
of each band once, as before over the whole width, plus a lock per band. Behaviour: unchanged (pictures and trigger statistics). Proof: host tests
`drawpipe::tests::bands::a_batch_in_bands_is_one_picture_whoever_draws_it` (lines and Dots, 1, 2 and 4 channels, the
helper alone and 1, 2 and 4 workers: pictures and statistics equal `draw_frame`, one band set a batch, no drawer's own
set, every charge back), `drawpipe::tests::zoom::the_workers_draw_the_zoom_from_the_codes_in_the_batch_bands` (Dots
in the zoom bands), `fastdraw::whole::tests::dots_from_the_codes_equal_the_portable_reference_and_the_decoded_channel`
(now also uneven bands), `tools/compare-base.sh` equal. Not verified on hardware: the lock contention and the band pass
cost of Dots on the unit.

Left for step 7: Dots with per-frame measurements (step 8), the worst-case bound of a noisy band (ADR 0088 rules 10 and
11), and removing the decoded Dots maps (`deposit_dots`, `dots_column`, the frame loop's `deposit_dots_t`) once the unit
run has shown the bound.

### Step 8: per-frame measurements from the codes

**8, PR 1: a measurement view keeps the codes path.** The quick measurements made on every frame the workers draw
(`framestats::CHEAP`: maximum, minimum, peak-peak, mean, RMS, standard deviation, AC RMS) turned the codes path of a
frame off (`draw_range`: `a.folds.is_empty()`), so every frame of a view with such a measurement was decoded to f32 on
every channel. Now a frame drawn from its read-out words is measured from them too: the software trigger of the record
(`wave::trigger_point_in`) and the statistics (`framestats::fold_frame_in`) read the samples through `wave::Samples`,
which the decoded frame and the read-out words (`drawpipe/measure.rs`, `CodeSamples`) both give. From the words, the
trigger source is decoded in the near window of the smoothed edge search (all of it only where the near search cannot
decide, as `refine_lane` does for the drawing), the nearest-event fallback decodes its windows, and a measured
channel's screen window is decoded in pieces of 4096 samples (16 KiB, in the first-level cache) whose sums continue in
the same 8 lanes; the channels without a measurement are not decoded for the statistics (the trigger source is decoded
for the trigger search only). The record's trigger point and its
`[floor, ceil)` window stay (open questions 3 and 4 of the sizing), and the sums stay the f64 sums of the decoded volts
(open question 5): the values are those of the decoded frame bit for bit, so `Behaviour: unchanged`. Integer sums over
the codes in the band pass ("changed: rounding") are left for a later PR, once the column pass and the bands are in.
Proof: host tests `ui/src/drawpipe/tests/codes_measure.rs`
(`measuring_from_the_codes_equals_measuring_the_decoded_frame`: trigger point and statistics as bits, five layouts,
four signals, six trigger and delay set-ups; `a_bus_trigger_on_a_peak_frame_from_the_codes_equals_the_decoded_frame`:
the protocol trigger on a Peak detect frame, read by the means of neighbours; `a_measurement_view_keeps_the_codes_path`:
through the pipe with a decode that is off by a volt, so a decoded frame would show). Not verified on hardware.

Left for step 8: the statistics from the shared column pass (step 4) and its bands (step 6) instead of a second walk
over the measured window; the frame loop's own statistics of the queue route (`fastdraw::Fold`, `fast_plan`) go with
that route.

### Step 9: the zoom from the codes

**9 PR 1: the dense zoom on the codes route.** With the zoom on, the workers decoded every frame and drew it twice
(`draw_frame` under the main and the zoom model): `draw_range` shut the codes route for the whole view. Now a frame
on the codes route draws its zoom picture from the same read-out words (`codes_frame` under the zoom's model, its own
trigger refinement at the zoom's column width, as `draw_frame` does on the decoded frame) where the zoom is dense
(`codes_route` of the zoom model: at most half a column a sample). Lines go into a second set of bands of the batch's
one picture (`bands::Bands` holds the main and the zoom picture, `columns(zoom width)`, boundaries in the zoom's global
columns, one charge for both, put together at the barrier into the set's zoom maps); Dots went into the drawer's own
set (`draw_frame_codes` into `phz`) until step 7 PR 2 put them into the zoom bands. A sparse zoom (the bench's
`4ch-1us-zoom`, about 1.5 columns a sample) still decodes the frame for both pictures, as do frames off the codes route.
The mailbox keeps spare bands only of the current sizes (the zoom on, off or resized changes them), and a worker thread
keeps eight row tables (two pictures of four channels with Dots). Behaviour: unchanged (both pictures equal to decoding
first). Proof: host tests `drawpipe::tests::zoom::the_zoom_from_the_codes_equals_the_zoom_of_the_decoded_frame` (1, 2
and 4 channels, lines and Dots, integer and fractional zoom factors, the window at both ends of the record and at a
delay of no whole sample, noisy and clipped signals; a dense zoom must take the codes path, a sparse one must not),
`drawpipe::tests::zoom::the_workers_draw_the_zoom_from_the_codes_in_the_batch_bands` (the helper alone and 1, 2 and 4
workers: no frame decoded for a dense zoom, both pictures equal to `draw_frame` on every frame, one band set a batch for
main and zoom, no drawer's own set for lines, every charge back; a sparse zoom decodes and draws the same pictures),
`drawpipe::tests::zoom::the_zoom_at_its_own_width_equals_the_decoded_zoom` (zoom pictures 640, 1001 and 243 columns wide
beside a main picture of 970, the window at both ends of the record and at a fractional delay, the helper alone and 1, 3
and 4 workers), `drawpipe::tests::zoom::bands_follow_the_zoom_on_and_off` (spares only of the current sizes), the
existing `the_workers_draw_the_zoom_picture_of_every_frame`, `tools/compare-base.sh` equal. ichnograph's zoom geometry
and picture tests on native codes (`dsp/tests/zoom_columns.rs`, and #947 and #956 while open) pin the portable side;
this step leaves `dsp/` untouched. Not verified on hardware.

Left for step 9: the sparse zoom from the codes (9 PR 2, the sparse kernel over codes through the sparse adapter,
after 2b), then removing the decoded zoom draw (`draw_frame(phz)` in `draw_range`) and the frame loop's zoom draw of
its own frames, and the Dots of the zoom in bands with the main Dots (step 7's bands).

## Open questions

- How to present pipeline counters on the web page. Experimental SCPI counter formats already exist; the page
  currently displays its own received pictures per second.
- How a record covering only part of the screen balances across bands.
- Whether lines and Dots share one plane once the Dots bound is measured.
- Margins of the deadline, and how fast the measured draw time follows a changed signal.
- One trigger refinement for every consumer of a capture remains open: #963 unified the near rule, while the
  workers and record path still refine at different resolutions.
