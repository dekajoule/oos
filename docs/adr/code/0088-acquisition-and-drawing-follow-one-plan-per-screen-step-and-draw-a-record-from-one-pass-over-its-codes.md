# ADR 0088: Acquisition and drawing follow one plan per screen step, and draw a record from one pass over its codes

- Status: proposed
- Date: 2026-11-29
- Category: code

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

## Decision

1. **One plan per screen step, one owner of its time.** The frame loop signals each step begin. One planner turns it
   into the step's plan: when the batch must be drawn and how many records it may hold. Fill, read, draw, merge and
   present follow that plan and keep no clock of their own. The board derives its fill from the plan through the
   interface the pipeline hands it (ADR 0074): the policy stays the board's, the pipeline names no board.
2. **The grant is what the workers can draw before the next step**, from the draw time measured for the current view.
   From ADR 0081 two principles stay: a batch is never shrunk below what the trigger checks of a batch need, and the
   acquisition waits, bounded, for buffers the workers still hold instead of reading a batch it must drop.
3. **A picture holds whole batches**, except in Single and while stopped, where a frame shows at once. The cost is
   latency, bounded by about one fill, one draw and one step, and counted.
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
   by named cause, so that acquired equals drawn plus the causes. Counters cost a small fixed share of a stage and are
   taken per unit of work, never per sample. They are new, experimental entries over SCPI and the web page
   (ADR 0055).
8. **The state line `:SYSTem:STATe?` is not changed.** Its `used` keeps today's meaning; frames left out for the
   wrong slope are a sub-count of it in the new counters and a named cause there.

### Data layout against the hardware (extends ADR 0083)

9. **The board hands the pipeline a profile** next to its kernel table: line size, cache sizes per core and per
   cluster, which cores are big and which little, vector width. The values are the family's documented ones first; a
   value read at run time is used only where it is complete and agrees. A family without a profile gets safe
   defaults. Placement takes its clusters from the profile. Above the hardware layer nothing names a core, a cache or
   a SoC (ADR 0074 stays).
10. **Hot structures are sized from the profile.** A kernel's working set, what it writes at random for one unit of
    work, fits the first-level data cache of its core; streamed reads and sequential writes do not count. A worker's
    other state fits its share of the cluster's cache. The picture exists once, without a copy per worker, and no
    two workers write the same cache line. Hot data is arrays of integers aligned to the vector width and the line.
11. **Budgets are tests, and tails are measured.** A test computes rule 10 for the largest screen against the profile
    and fails when a change outgrows it; sizes and alignments are checked at compile time. The stage counters of
    decision 7 report p50 and p99, because a layout that is fast on average but spills now and then shows as a
    stutter.

Pipeline and FPGA changes report the benchmark suite against the recorded baselines; blind time is its headline
number. Acquisition and displayed-record estimates are reported together. The
[plan page](../../draw-pipeline-plan.md#benchmark-plan) defines the measures, required cells and baseline rules, and
holds the numbers.

### Invariants, each checkable

- Every fill wait, grant and merge of a run belongs to the plan of one step (simulated unit, injected time).
- Per step, the stages of its batch fit the step, or the step is counted late with the stage named.
- Kept pictures equal late steps plus steps without a batch.
- Acquired frames equal drawn frames plus the named causes.
- Every frame of a drawn batch is in the same picture, outside Single and stopped.
- No picture without a drawn frame, except right after a view change.
- Each kernel of the representation equals its reference, or stays within its stated bound.
- Rule 10 holds for every hot kernel on the largest screen, by test; the picture's memory does not grow with the
  number of workers.

### Left open

How the plan is computed, how work is split between workers, the layout of the representation and of what a worker
writes, kernels whose working set depends on the signal (Dots on a noisy trace), the margins and first grants, and
the counter formats are decided per step and proven by measurement. The plan page holds the current thinking.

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

## Consequences

- One owner of a step's time; a late stage shows in its counter instead of as a frozen picture.
- One way from a dense record to the picture.
- Whole batches cost latency, bounded by about one fill, one draw and one step, which is counted.
- `:SYSTem:STATe?` is unchanged; the new counters are experimental remote entries.
- The workers keep one picture between them instead of one each. A new family states its profile or runs with the
  defaults.
- Worth a second look: when a view's draw time varies so much that plans miss steps.

## References

[ADR 0055](0055-the-remote-interface-is-stable-and-versioned.md), [ADR 0059](0059-batch-is-the-only-draw-path.md),
[ADR 0074](0074-the-board-names-no-signal-code-its-policy-is-its-own-and-the-draw-pipeline-is-handed-to-it.md),
[ADR 0081](0081-the-acquisition-arms-only-what-the-deposit-workers-can-draw.md),
[ADR 0083](0083-hot-paths-are-data-oriented-and-a-family-may-plug-in-its-own-kernels.md),
[draw-pipeline-plan.md](../../draw-pipeline-plan.md).
