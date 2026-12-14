# Draw pipeline steps 4 to 6: cost of the column pass, the dirty fold and the bands

Cost note for steps 4, 5 and 6 of the PR series in
[draw-pipeline-plan.md](../draw-pipeline-plan.md#pr-series-and-per-step-exit-evidence). The plan has the principles
and the data layout (ADR 0088); this page states bytes moved and work per record for each step, and which portable
reference is the equality oracle. Nothing here is measured on a unit. Every figure is arithmetic on the code of
this tree (`dsp/src/columns.rs`, `ui/src/fastdraw.rs`) and is **not yet verified on hardware**. No performance
claim follows from it.

## Assumptions

- One channel, one record of N 16-bit codes, stride 1. N = 1 Mpt (2,000,000 bytes) and 10 Mpt (20,000,000 bytes).
- Screen map w = 970 columns, h = 448 rows, 16-bit pixels, weight 24 (`drawpipe.rs`). Both records are dense:
  x_per_sample is about 0.00097 (1 Mpt) and 0.000097 (10 Mpt), under the dense limit of 0.5, with about 1,031 and
  10,309 samples per column.
- Four workers (four A53) and bands of 243 columns. The L1 data cache is 32 KiB, 64-byte lines, L2 512 KiB per
  cluster (from the SoC's documentation, not verified on hardware, see the plan).
- A record of c channels repeats the per-channel figures c times. An interleaved record read by one shared pass moves
  the bytes of all lanes once, `2 * N * stride`, where per-lane passes would move them `stride` times.

## Step 4: shared column pass over codes

`column_spans`, the portable reference, reduces each column's codes but the last with `word_extremes` (`[a, b - 1)`)
and loads the last one separately, so it loads each of the column's codes once. It keeps that last code as the next
join. Only the first nonempty column of a call that starts past sample 0 loads its join from the record, 2 B more.
Per column it converts at most two extrema and one join, and rounds two rows.

The drawing's walk over codes (`deposit_lanes_band` in `ui/src/fastdraw.rs`) differs. It reduces all of `[a, b)` and
loads the join at `a - 1` again for every nonempty column with `a > 0`: at most `w` extra loads, 1,940 B, per record
and channel on top of the `2 * N` bytes scanned.

| Per record | 1 Mpt | 10 Mpt |
|---|---:|---:|
| Codes read, once | 2,000,000 B | 20,000,000 B |
| Row spans written, `4 * w` | 3,880 B | 3,880 B |
| Sample edges written, `(w + 1) * 8` | 7,768 B | 7,768 B |
| Written, total | 11,648 B (11.4 KiB) | 11,648 B |
| Code-to-volt conversions, at most `3 * w` | 2,910 | 2,910 |
| Row projections and roundings, `2 * w` | 1,940 | 1,940 |
| Min and max over codes | 1,000,000 each | 10,000,000 each |
| 128-bit vector steps, 8 codes each, min and max | about 250,000 | about 2,500,000 |

The pass is linear in N and read-bound. The records exceed the 512 KiB L2, so the 2 N bytes stream from memory once.
The written side is 0.6 % of the read at 1 Mpt and 0.06 % at 10 Mpt. The per-column work (conversion, projection)
does not grow with N.

The replaced dense path decodes the record to `f32` and then reduces the floats: it reads 2 N, writes 4 N and reads
4 N again, 10 N bytes in total, so 10,000,000 B at 1 Mpt and 100,000,000 B at 10 Mpt. The shared pass moves 2 N. This
comparison is from the code path, not from a counter.

## Step 5: dirty fold

A record adds two difference entries per nonempty column (`add_spans_t`, `diff_span`) and nothing per sample. The fold
(`fold_t`) sums them once per screen step, for the rows a step touched, and clears them.

| Per record | 1 Mpt | 10 Mpt |
|---|---:|---:|
| Entries written, `2 * w` read-modify-writes | 1,940 u16 | 1,940 u16 |
| Payload moved | 3,880 B read, 3,880 B written | same |
| Cache lines touched, worst case, 2 per column | 1,940 lines (124 KB) | same |
| Work | 1,940 wrapping adds | same |

| Per screen step, worst case, all rows dirty | Any N |
|---|---:|
| Transfers beyond L1, assuming the running row stays in L1 | |
| Difference plane read, `(h + 1) * w * 2` | 871,060 B |
| Difference plane cleared (written) | 871,060 B |
| Map read and written, `w * h * 2` each | 869,120 B each |
| Transfers beyond L1, total | 3,480,360 B (3.3 MiB) |
| Logical accesses of the running row (L1 hits), upper bound | |
| Nonzero scan, at most 1 read of `w * 2` per row, 448 rows | 869,120 B |
| Map add, reads the running row, 448 rows | 869,120 B |
| Running update, reads and writes the running row, 448 rows | 1,738,240 B |
| Logical accesses of the running row, at most | 3,476,480 B |
| Model, not an instruction count: 8-pixel steps over the screen for each of scan, map add, running update | about 54,000 |

The first group counts bytes that cross the L1 boundary and holds only if the running row of a band (`2 * 243 = 486 B`)
stays resident, which is **assumed**, not measured. The second group counts logical loads and stores of that row, which
hit L1. The scan (`any` in `fold_packed_bands`) stops at the first nonzero entry, and a row without one skips the map.
The logical byte counts are therefore upper bounds, not a fixed cost of a full screen. With plane and map included
they are at most 6,952,960 B for 8 accesses of `w * 2` per row over 448 rows with a full scan, and at most 6,954,900 B
with the write that clears the running rows at the end (1,940 B). The latter is about 2 times the transfer figure, in
bytes. The running row is the plane's first dirty row.

The fold is independent of N. Its share of a record is the step total divided by c, the records of the step. Rows with
nothing running pass the map by, so a sparse picture costs less. The cost of the replaced interim accumulator is not
restated here.

The fold is exact only while the running sum of one pixel stays below 65,536. The difference entries and the running
row are `u16` (`diff_span`, `fold_t`): they wrap, and only the add to the map saturates. With weight 24 the sum holds up
to 2,730 spans over one pixel in a step, and `fold_packed_bands` leaves that to its caller. The frame loop's fast path
(`Ui::fast_draw_all`) bounds it. `fast_plan` states for each frame how many spans of weight 24 it puts on a column of a
channel (`FastFrame::per_column`): a dense frame of lines one, and every screen record (lines, dots or min/max pairs) at
most `3,600 / w + 3`, 6 at a width of 970; the most found is `3,600 / w + 1`, the rest is reserve. The frames of a call
are folded in groups whose counts sum to at most 65,535 (`diff_groups` in `ui/src/ui/acquire.rs`); a full queue of
hardware frames (`QUEUE_MAX`, 256) is one group. The dots of a dense frame have no such bound, since one column can hold
thousands of samples on one row: a call with such a frame collects saturating pixels in the same packed layout
(`dot_span`, `fold_dot_bands`), which cannot wrap, the spans of its other frames included. Where the samples of a column
stay on a row, a run of them is added once. The grant of `RecordBand` (32,767 records) bounds unit counts, not weighted
sums: its plane holds counts of at most one per record and pixel, and the weight is applied with a saturating multiply
in the fold.

## Step 6: bands

The tree has two banded paths. Neither is the model that the table below counts.

- The codes route (`ui/src/drawpipe/bands.rs`) draws a batch into one picture of maps in bands of 243 columns, `h` rows
  each, with no difference plane. Any drawer draws a frame into each band the frame reaches, each under its lock. Its
  walk (`deposit_lanes_band`) loads the join again in every nonempty column with `a > 0`: at most 1,940 B per record
  and channel (step 4).
- The packed fold (`ui/src/ui/acquire.rs`) keeps a difference plane of `w * (h + 1)` entries per active channel,
  871,060 B, and splits it into jobs whose width depends on the helpers and the channels on.

The table and the next paragraph count the portable span model of the plan, which is not what either path does: each
worker owns 243 columns of one picture of differences and draws those columns of every refined record from
`band_spans`. The codes of a record are split at band edges, so the total read stays 2 N and each worker reads
about N / 4 codes.

| Per record and worker | 1 Mpt | 10 Mpt |
|---|---:|---:|
| Codes read, about `2 * N / 4`, contiguous | 500,000 B | 5,000,000 B |
| Codes read, all four workers | 2,000,000 B | 20,000,000 B |
| Row spans and edges of the band, `243 * 4 + 244 * 8` | 2,924 B | 2,924 B |
| Difference entries written, `2 * 243` | 486 u16 | 486 u16 |
| Difference-entry lines touched, at most (`486 * 64`) | 486 (31,104 B) | 486 (31,104 B) |
| Difference plane kept, at most `243 * 449 * 2` | 218,214 B (213 KiB) | same |

The 486 lines count only the difference entries a record touches, 31,104 B, which is below 32,768 B. The codes
streaming through L1, the spans and edges (2,924 B) and the stack and other state also use L1, so the whole pass does
not fit and no whole-pass L1 residence is claimed. Whether the entry lines survive the code stream is not verified and
needs a measurement on a unit (cache-miss counters). A second channel in the same band doubles the entry lines.

The 970 columns make bands of 243, 243, 243 and 241 columns. In the model their difference planes are, per channel,
one picture, `970 * 449 * 2 = 871,060 B`, so the memory does not grow with the workers. Four buffers of the largest
band would hold `4 * 218,214 = 872,856 B`, 1,796 B of it padding. The model's bands move no more codes than the
portable pass of step 4, apart from one join load at a band's start, and add one hand-over of spans and edges per
record (11,672 B in all bands), which is 0.6 % of the codes at 1 Mpt.

Before step 6 each drawer on the codes route had a full picture of its own. The plan counts 3.3 MiB for four channels
per worker, four copies. That is the replaced baseline, not the current code.

How a record covering only part of the screen balances across bands is open in the plan.

## Equality oracles

| Step | Faster path | Portable reference that decides equality | Where it is |
|---|---|---|---|
| 4 | `column_spans` and its kernel (`word_extremes`) | Rows: the scalar renderer oracle `renderer_rows` (decode every sample, reduce in volts). Source ranges: the test `source_ranges_match_forward_sample_placement`, which builds its own expected ranges (#792, #819) | `dsp/src/columns/tests.rs` |
| 4, picture | codes straight into the map | Complete deposit maps through `draw_frame_codes`, pictures through `tools/compare-base.sh` | `ui/src/drawpipe.rs`, `tools/compare-base.sh` |
| 5 | `add_spans_t` into differences, `fold_t` once a step | c saturating adds of the same spans: `add_spans` into a map. `fold_t_cols` is the reference for the vectorised fold | `ui/src/fastdraw.rs` |
| 6 | Bands of 243 columns | The same record set drawn as one band of w columns (`add_spans_t`, `fold_t` with `band_cols = w`), and `add_spans` for the picture; live run through `tools/compare-base.sh` | `ui/src/fastdraw.rs`, `ui/src/board/dho/hw/liverun.rs` |

Dots stay outside these steps (step 7 of the plan). Their reference is `deposit_dots_band` and the scalar walk in
`dsp/src/columns/dots/tests.rs`.
