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

### Step 3b: whole-path grant

**What the planner can read today.**

- In `ui/src/drawpipe.rs`, workers update `Cost` once per worker batch with work drawn. Its two `u64` fields
  hold the view generation and smoothed elapsed nanoseconds per frame. A different generation starts a new average.
  `Pipe::grant` uses worker count and a fixed 33 ms period, returning the caller's cap without a matching sample.
  The DHO board refreshes this grant before arm or prearm and applies its trigger minimum in `hw/plan.rs`.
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
  atomic `u64` diagnostics. Presentation has zero declared slots. The frame loop and GPU helper own output outside
  the ledger today. Allocation counts alone say nothing about the bytes held by a deep retained record.

**Proposed grant.** Open one reservation per batch and view before arm. Through the injected board interface, the
shared scheduler on the acquisition thread receives the planned record count, bytes per record, planned source time
and injected time. It returns a record count and an opaque reservation. The board alone decides legal geometry for
arm or prearm. Keep that geometry for the subsequent read.

For a measured worker route, the ceiling in records is `min(cap, floor(W * P / c) saturating_sub U)`.
`W` is the drawer count fixed at pipe startup. Express the current screen period `P` and worker cost per record `c` in
nanoseconds. The frame loop sets `pacing::PERIOD_US` (process-wide atomic `u32`) for timer or flip pacing.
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

After the bounded, interruptible buffer wait, the proposed newest-only fallback declares exactly one expected record
before arm. The board must fund the legal read in its free Transport-charged DMA buffer, the Retained copy and
intake through presentation. Keep the DMA charge through the copy. Record known exclusions at arm and reconcile
actual read counts at delivery. Today the no-buffer path in `hw/batch.rs` excludes `avail - 1` after read.
The barrier must know which record to await even if the physical read spans more records. If the route cannot
reserve its full cost, leave the source unarmed and count one blocked opportunity.

**Original target and cancellation.** The proposed frame-loop step number is an atomic `u64`, advanced before each
screen step, including steps without a merge. Before arm the barrier receives the frozen batch ID, first sequence,
acquisition stamp, worker generation, admission step and original target (each `u64`), expected count (`u32`) and
route (full, newest-only or single record, one byte). First sequence and count identify the admitted range through
the newest sequence. The barrier also reads the current step, presentation service term and the reservation's
owner handles. Each handle follows its allocation to final retirement. With times in the same units, set

```text
target = admission_step + max(1, ceil(time_to_projected_presentation / P))
```

Project completion from admission, including work already ahead on each resource. For example, the worker queue
contains `U` waiting records plus the remaining service of claimed records still computing. Include both before the
new batch's worker service, and include queued merge and output service before presentation. Use the same ledger
projection for admission and the target. The board supplies planned fill and record-span time. Intake uses a per-view batch average. Treating intake as fixed
per batch is an assumption to verify against intake CPU and payload observations. Worker elapsed time includes
contention. Check acquisition-thread help within Read, representation work and handover within the worker interval,
and analysis, merge and display work within the screen step. The stage tails are cumulative observations. Check
helper CPU separately. The formula predicts a target and needs the full-path tests below to establish capacity.

Several batches can share a target. Carry each late batch's original target forward and its backlog into later
admission. Attribute lateness once to source, intake, draw, merge or output. A late trigger alone does not make the held
picture late. Until the whole-batch barrier lands, a merged set reports its oldest target. At the barrier, commit
the batch once against its own target. Include the newest record in the batch feed. It earns at most one drawing
credit. Decode records a named `Filtered` exclusion for a rejected slope or an off-trigger second frame of two.
The Retained copy supplies measurements and adds zero to `used`. A STOP reread also earns zero drawing credit.

The board advances `hw_stamp` for a changed prior request if the stamp has not already advanced.
The worker's `View::gen` advances on a key or stamp change. Its key includes trigger level.
Invalidate stale pending work on either identity mismatch.
The presenter compares the displayed mapping (`HeldView` in `ui/src/ui/acquire.rs`). A trigger-level change alone keeps
the picture. A mapping change clears it and reprojects the held record without drawing credit.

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
service. Remove the frame loop's independent admission limit. Retain the timing behind `fast_take_next` as a
presentation service input. Carry overflow to the next step with its original target. Queue draining cannot discard
an admitted record as `NotTaken`. The progress bound and retained-queue loss policy remain for review.

**Proposed readings.** At each decision the acquisition thread publishes the paired cap and grant (two `u32` record
counts, latest decision) and accumulates blocked opportunities and pre-delivery cancellations (two `u64` counts).
At commit the barrier records positive slip in steps against the frozen target and counts late batches by the first
delaying stage, including output. On invalidation the terminal owner counts obsolete batches
and excluded records separately.
The frame loop counts held screen steps once per tick, with disjoint late and no-batch causes.
For review, classify a due uncommitted batch held for output as a subcause of Late. Test the frozen deadline
independently of worker activity. These totals use `u64` for the life of the process.
Snapshot Presentation charged/bound (slots) with refused allocations and failed
retirements to distinguish a busy output from idle input. Attribute output failures at the output owner because
the existing failed-release count covers all owners. The public query format remains open.

**Proposed cost.** Each UI step publishes one eight-byte step number and adds no clock read. Per admission, reuse the
view and cost locks. Read four bytes of period, the 16-byte cost and eight bytes of backlog, plus one eight-byte step
number and two pointer-width fields per owner checked. With five owners and eight-byte fields this last term is at
most 80 bytes. These counts describe field payload, excluding locks, cache-line transfers and reservation updates.
Reuse the board timestamp and add one injected time read at intake completion per batch. Keep the two worker time
reads per worker batch. Add no per-record clocks, allocation or sample copy. Budget at most 64 bytes of reservation
metadata per live batch and 16 bytes per accumulator for target tracking. Prove sizes and pool bounds in tests.
In addition to the step store, budget one eight-byte held-step update per tick, eight bytes for the decision pair
and at most two eight-byte counter updates per outcome. Account for the projection per batch as one read and one
write of an eight-byte reserved-time total per declared resource. Resource count is fixed by the adapter profile.
These are field sizes and design bounds. A unit run must measure payload bytes/s, reads/s, records/s and link utilization.

**Proposed host tests.** Drive the production interface with injected time and explicit completion events.

- `whole_path_fits`: vary period, worker cost, backlog, legal geometry and record bytes across view changes.
  Check zero cap, exhausted service and a legal floor above capacity all decline. At timeout, assert a funded newest-only grant
  names exactly one expected sequence before arm. Withhold a required charge and assert zero arms.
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
Three decisions for the maintainer remain before implementing the barrier:

- Does the queue route without workers survive step 3c?
- When STOP arrives with a complete same-mapping batch, does the barrier commit or cancel it?
- Should a due batch waiting for output capacity count as a subcause of Late in the held-step total?

## Open questions

- How a record covering only part of the screen balances across bands.
- Whether lines and Dots share one plane once the Dots bound is measured.
- Margins of the deadline, and how fast the measured draw time follows a changed signal.
- The counter formats over SCPI and the web page.
