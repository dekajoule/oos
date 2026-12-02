# ADR 0088: Acquisition and drawing follow one plan per screen step, and draw a record from one pass over its codes

- Status: accepted (2026-12-02, by the maintainer)
- Date: 2026-11-29
- Category: code

Review amendment, 2026-12-01: complete-path reservations, live conservation and overload policy. The record stays
proposed; no new record supersedes it.

Supersedes ADR 0081. Extends ADR 0083. Builds on ADR 0059 and keeps ADR 0074 (ADR 0074 and ADR 0081 are still
proposed). When this record is accepted, ADR 0081 becomes "superseded by ADR 0088". Measurements, current thinking
and the migration are in [draw-pipeline-plan.md](../../draw-pipeline-plan.md).

## Context

In batch mode (ADR 0059) a record passes through fill, grant, read, draw, merge and present. Each stage grew its own
clock and budget, and the drawing grew two ways to the same picture (decode to volts, or draw from the read-out
words) chosen by a set of gates. On a DHO804 most of a record's cost is the deposit into the picture and the merge of
the workers' pictures; the decode is a small share, and the screen's picture is several times larger than the cache
the drawing cores share (plan page). ADR 0083 says how a hot loop treats its data, not how much of it may be live at
once.

The owner settled the timing: a step without a new frame keeps the last picture; the board plans its fill against
the screen's steps; a batch is what the workers can draw before the next step, with the draw time measured per view,
in a record that supersedes ADR 0081; a picture holds whole batches except in Single and while stopped; lost frames
are counted by named cause, readable over SCPI and the web page, and the state line is not changed. The owner also
asked that the successor of ADR 0081 and the data-oriented design be sections of this one record.

A worker-only budget leaves source intake and helper service uncharged. This amendment proposes complete-path
service and reservations across steps, with separate acceptance for sparse and intake paths. The stock-image
comparison is still to come with `tools/device-bench.py`; the [plan](../../draw-pipeline-plan.md) holds its status.
Late stages were already permitted and counted. These proposed rules are not yet verified on hardware.

## Decision

1. **One plan per screen step, one scheduler and reservation ledger.** The shared signal/drawpipe layer owns the
   scheduler. It executes on the acquisition thread through the injected pipeline interface (ADR 0074). The UI frame
   thread publishes step/view snapshots and presents sealed results without waiting. Workers execute charged tasks.
   Across the interface pass neutral identities, capabilities, service profiles, abstract work/byte/deadline
   reservations, immutable handles, completions and cancellation. The board owns policy and derives legal arm counts,
   fill/read/prearm, trigger minima and recovery; the scheduler cannot set arm counts or registers.
2. **The grant prices the complete path:** source intake, owned storage, representation, helper/worker CPU, analysis
   contention, handover, merge and presentation. Reserve bounded capacity before producing or accepting work. The one
   ledger covers participating CPUs, memory and elapsed dependencies. Operation, cancellation and recovery timers
   remain; they are not competing admission budgets. Source-specific successor-admission rules belong to the board
   contract and are stated once in the adapter plan. From ADR 0081 two principles stay: a batch is never shrunk below
   what the trigger checks of a batch need, and acquisition waits, bounded, for buffers the workers still hold
   instead of reading a batch it must drop.
3. **A picture holds whole batches**, except in Single and while stopped, where a frame shows at once. A reservation
   names its batch, view, original target step and live charges. Indivisible work may target a later step; several
   batches may target one step. A late batch keeps its original target, identity and charge and reduces subsequent
   admission. Completion, control and credit return can progress between picture ticks. Whole-batch visibility,
   immediate Single/stopped completion and counted late-step behavior stay; their latency is counted.
4. **A step without a newly drawn batch keeps the last picture.** A picture is never cleared before a frame that draws
   is in it, except at a view change: a change of the mapping starts a new picture, the old one is not shown under the
   new view, and the first grant of the new view is conservative.
5. **The newest frame keeps its route** (ADR 0059) for what needs a whole record: measurements, decoders, one-frame
   batches and Single. Only its drawing joins its batch.
6. **One representation per dense record.** A dense record is read once, as codes, into one shared representation
   that the lines, Dots, statistic measurements, zoom and Average consume. It is exact where the consumer needs it:
   rows and dots equal the volts way in every bit; statistics are exact while the board's decode of a channel is
   affine, which becomes part of the board's contract for handing out codes; anything with a rounding difference
   states its bound (ADR 0083, point 4). Exact volts are still derived from codes, on demand, for the trigger refine,
   time measurements, sparse records, math, decoders and stored or exported records. The gates that choose between
   the two ways today retire.
7. **Every stage is observable.** Per stage, CPU and wall time with their tails; per step, the grant against its cap,
   late stages, kept and blank pictures, view changes and latency; per frame, the path taken and every frame not drawn
   by named cause. At any cut, acquired records equal first-committed represented records plus named exclusions plus
   in-flight records. Interval checks include inventory at both ends; in-flight is zero at quiescence. Raw auxiliary
   reads, retained-window reuse, held pictures and STOP redraw gain no new acquisition credit. Unknown fault extent
   stays unknown. Late versus no-batch kept causes are disjoint. Counters cost a small fixed share of a stage and are
   taken per unit of work, never per sample. They are new, experimental entries over SCPI and the web page
   (ADR 0055).
8. **The state line `:SYSTem:STATe?` is not changed.** Its `used` keeps today's meaning; frames left out for the
   wrong slope are a sub-count of it in the new counters and a named cause there.

### Data layout against the hardware (extends ADR 0083)

9. **The board hands the pipeline a profile** next to its kernel table: line size, cache sizes per core and per
   cluster, which cores are big and which little, vector width, and fixed, byte, descriptor, record and dirty-area
   service terms, parallel capacity and measured tails. The hardware values are the family's documented ones first;
   a value read at run time is used only where it is complete and agrees. A family without a profile gets safe
   defaults, including conservative unknown service terms. Placement takes its clusters from the profile. Shared
   scheduling consumes the service profile without naming a core, cache or SoC (ADR 0074 stays).
10. **Hot structures are sized from the profile.** A kernel's working set, what it writes at random for one unit of
    work, fits the first-level data cache of its core; streamed reads and sequential writes do not count. A worker's
    other state fits its share of the cluster's cache. The picture exists once, without a copy per worker, and no
    two workers write the same cache line. Hot data is arrays of integers aligned to the vector width and the line.
11. **Budgets are tests, and tails are measured.** A test computes rule 10 for the largest screen against the profile
    and fails when a change outgrows it; sizes and alignments are checked at compile time. The stage counters of
    decision 7 report p50 and p99, because a layout that is fast on average but spills now and then shows as a
    stutter. Proofs of rules 10 and 11 include worst-case dirty/noisy Dots, scratch, queues and active views, not only
    a favorable trace. Representation geometry and constants stay in the plan.
12. **Overload preserves admitted work and bounded progress.** Safety, control, cancellation and ownership return
    always progress. Preserve admitted acquisitions to commit or a named exclusion; they are never silently replaced
    by newest input. Allocate discretionary capacity in order to acquisition, analysis, remote snapshots and
    presentation of new content, with reserved progress for useful analysis and presentation. When triggers exceed
    service, reduce future admission or apply bounded source backpressure; count blocked/unarmed opportunities
    separately from read-record exclusions. Invalid, obsolete-view and fault outcomes remain explicit. Only declared
    latest-value telemetry or unadmitted presentation requests coalesce; accepted commands, results and ordered
    statistical work cannot vanish.

Pipeline and FPGA changes report the benchmark suite against the recorded baselines; blind time is its headline
number. Acquisition and displayed-record estimates are reported together. The
[plan page](../../draw-pipeline-plan.md#benchmark-plan) defines the measures, required cells and baseline rules, and
holds the numbers.

### Invariants, each checkable

- Exactly one ledger accounts for every admitted operation and live allocation; retained work stays charged across
  steps, settings changes and cancellation.
- Every fill wait, grant and merge belongs to a reservation with an original target step. Delayed work retains that
  target and commits once when complete; a stage missing its target is counted late with the stage named.
- The scheduler cannot write arm counts. Board-declared reservations can be declined without admitting unbounded
  output or losing control progress.
- Kept pictures equal late steps plus steps without a batch, with disjoint causes.
- Interval conservation holds at arbitrary event cuts, including STOP and faults: acquired records plus opening
  in-flight inventory equal first-committed represented records plus named exclusions plus closing in-flight
  inventory. Unknown observations cannot pass as zero.
- Every required record, channel and chunk of a drawn batch is in the same picture, outside Single and stopped;
  missing work cannot publish a partial picture.
- No picture without a drawn frame, except right after a view change.
- Each kernel of the representation equals its reference, or stays within its stated bound.
- Rule 10 holds for every hot kernel on the largest screen, including worst-case dirty/noisy Dots, scratch, queues
  and active views, by test; the picture's memory does not grow with the number of workers.
- Under full pools and sustained overload, retirement, useful analysis and presentation make bounded progress;
  every admitted record has a terminal outcome.
- Tests use injected time and events. Unit acceptance measures the full path, including helper CPU and intake.

### Left open

How the plan is computed, how work is split between workers, the layout of the representation and of what a worker
writes, representations that prove the worst-case Dots bound, the margins and first grants, and the counter formats
are decided per step and proven by measurement. The plan page holds the current thinking.

### Migration

A strangler. Observability lands first. Then one stage per step, each in its own pull request that removes the code
it replaces. Each step is marked unchanged (equal under `tools/compare-base.sh`) or changed, with its proof named in
the plan page, and is measured on a unit against the step before.

## Alternatives

- **More gates on the two ways.** Every gate is a place where they can disagree, and the deposit and merge stay as
  they are.
- **A full rewrite.** It cannot be compared stage by stage, and a regression cannot be bisected.
- **Amending ADR 0081.** The owner chose a new record; the fixed budget is what changes.
- **Removing only the volts.** It saves at most the decode share.
- **Each worker's picture within its cache share.** Not possible at the screen sizes of the supported families.
- **Cache figures read at run time only.** Not every board reports them completely.
- **A new superseding ADR.** It would duplicate a still-proposed decision.
- **Independent stage budgets.** They conceal aggregate contention.
- **Newest-wins for admitted acquisitions.** It makes batch and accounting promises false.
- **Strict one-step completion.** It is unnecessary; counted late-step behavior stays.

## Consequences

- One owner of a step's time; a late stage shows in its counter instead of as a frozen picture.
- One way from a dense record to the picture.
- Whole batches and later target steps cost latency, which is counted. Admission may decline under overload; its
  effect is visible as source coverage and latency, not hidden record loss.
- `:SYSTem:STATe?` is unchanged; the new counters are experimental remote entries.
- The workers keep one picture between them instead of one each. A new family states its profile or runs with the
  defaults.
- Concrete grants, service coefficients, storage sizes and the stock-first PR/parity-gate series belong in the plan.
- Worth a second look: when a view's draw time varies so much that plans miss steps, the ledger costs more than the
  contention it avoids, or measured tails defeat its declared bounds.

## References

[ADR 0055](0055-the-remote-interface-is-stable-and-versioned.md), [ADR 0059](0059-batch-is-the-only-draw-path.md),
[ADR 0074](0074-the-board-names-no-signal-code-its-policy-is-its-own-and-the-draw-pipeline-is-handed-to-it.md),
[ADR 0081](0081-the-acquisition-arms-only-what-the-deposit-workers-can-draw.md),
[ADR 0083](0083-hot-paths-are-data-oriented-and-a-family-may-plug-in-its-own-kernels.md),
[draw-pipeline-plan.md](../../draw-pipeline-plan.md).
