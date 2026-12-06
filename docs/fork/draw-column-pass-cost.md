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

`column_spans` reads each code once, reduces each column's codes to two extrema with `word_extremes` and projects two
rows. Per column it converts at most two extrema and one join, and rounds two rows.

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
| Difference plane read, `(h + 1) * w * 2` | 871,060 B |
| Difference plane cleared | 871,060 B |
| Map read and written, `w * h * 2` each | 869,120 B each |
| Moved in total | 3,480,360 B (3.3 MiB) |
| Vector steps, 8 pixels each, add and saturating add | about 54,000 each |

The fold is independent of N. Its share of a record is the step total divided by c, the records of the step. Rows with
nothing running pass the map by, so a sparse picture costs less. The cost of the replaced interim accumulator is not
restated here.

The fold is exact only while the running sum of one pixel stays below 65,536: `fold_t` wraps the differences and
saturates only when it adds to the map. With weight 24 that holds up to 2,730 records over one pixel in a step. The
plan's grant bound of 32,767 records (`i16` entries) does not cover weight 24. Step 5 must state the bound it proves,
and a test with a step at the bound.

## Step 6: bands

Each worker owns 243 columns of one picture and draws those columns of every refined record. The codes of a record
are split at band edges, so the total read stays 2 N and each worker reads about N / 4 codes.

| Per record and worker | 1 Mpt | 10 Mpt |
|---|---:|---:|
| Codes read, about `2 * N / 4`, contiguous | 500,000 B | 5,000,000 B |
| Codes read, all four workers | 2,000,000 B | 20,000,000 B |
| Row spans and edges of the band, `243 * 4 + 244 * 8` | 2,924 B | 2,924 B |
| Difference entries written, `2 * 243` | 486 u16 | 486 u16 |
| Lines touched, at most | 486 (30.4 KiB) | 486 (30.4 KiB) |
| Difference plane kept, `243 * 449 * 2` | 218,214 B (213 KiB) | same |

The touched set of a record fits the 32 KiB L1 with 1.6 KiB to spare; a second channel in the same band does not fit
at the same time. Four bands hold 872,856 B, one picture, so the memory does not grow with the workers. Today's full
picture per worker is 3.3 MiB for four channels, four copies. Bands move no more codes than step 4 and add one
hand-over of spans per record (11,648 B in all bands), which is 0.6 % of the codes at 1 Mpt.

How a record covering only part of the screen balances across bands is open in the plan.

## Equality oracles

| Step | Faster path | Portable reference that decides equality | Where it is |
|---|---|---|---|
| 4 | `column_spans` and its kernel (`word_extremes`) | The scalar renderer oracle `renderer_rows`: decode every sample, reduce in volts. It also checks the source ranges (#792, #819) | `dsp/src/columns/tests.rs` |
| 4, picture | codes straight into the map | Complete deposit maps through `draw_frame_codes`, pictures through `tools/compare-base.sh` | `ui/src/drawpipe.rs`, `tools/compare-base.sh` |
| 5 | `add_spans_t` into differences, `fold_t` once a step | c saturating adds of the same spans: `add_spans` into a map. `fold_t_cols` is the reference for the vectorised fold | `ui/src/fastdraw.rs` |
| 6 | Bands of 243 columns | The same record set drawn as one band of w columns (`add_spans_t`, `fold_t` with `band_cols = w`), and `add_spans` for the picture; live run through `tools/compare-base.sh` | `ui/src/fastdraw.rs`, `ui/src/board/dho/hw/liverun.rs` |

Dots stay outside these steps (step 7 of the plan). Their reference is `deposit_dots_band` and the scalar walk in
`dsp/src/columns/dots/tests.rs`.
