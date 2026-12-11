# Live display compression (next round 2.2, perf plan item 7)

Status: **on by default** since 2026-12-07, the maintainer's decision, as in the fork's release v0.2.2, whose image
set `acq.compress = on`. The way back: `acq.compress = off` in /oos/system.conf, or `OOS_COMPRESS=0` (or empty) for
oos-ui alone; `OOS_COMPRESS=1` switches it on over a file that says off. Each view still has to qualify (`When it is
on` below); Dots On never compresses.

The floor `k_min` below which a view stays raw is 3 for short records since 2026-12-09 (12 before; verified on the
unit at 1 ch 1 us/div only, "Why `K_MIN` is 3") and 7 for large ones; both can be set (`acq.compress.k_min`, "Setting
the floor" below).

What ran on which unit (details under Evidence):

- **Verified on the unit**, a DHO804, 2026-11-13, with the fork's code of that day: steps 2, 6 and 7 of the procedure
  below passed (fork rounds 5 and 8, release v0.2.2), and the fall-backs of step 8 read `compress k 1`.
- **Not yet verified on hardware**: this tree's code on the DHO924S with compression on by default (the factor for
  the time/div on screen, Dots On kept raw, `RAW_PERIOD`). Its checks are in "Unit run with the default on" below.
- The played window (`acq.play_window`, "Played window" below) is on by default since 2026-12-09, the maintainer's
  decision, after a unit run on the DHO924S: 1 ch 10 us/div 973 -> 1,236 records used a second, STOP and Single
  pictures as without the crop, no crop refused. The way back: `acq.play_window = off` in /oos/system.conf, or `OOS_PLAY_WINDOW=0`
  (or empty) for oos-ui alone.

## What it does

At 1 us/div and slower a frame holds more samples than the screen has columns. Without compression every sample is
read, decoded and deposited. In an eligible view the FPGA's play chain (0x1170, `seq::Settings::compress` = k) sends
min/max pairs at one point per k samples, targeting `POINTS_PER_COLUMN` = 4 points (two pairs) per screen column,
from k = `K_MIN` = 3, or from `K_MIN_LARGE` = 7 where a raw frame is large (below it every sample is read, see
"When it is on").
The samples per column are those of the time/div on screen: with the fine time base the record is that of the step
above, and k follows the screen (4 us/div, 1 ch, 1.25 GSa/s: k = 12, 4.2 points per column; at 2.1 us/div the
screen's k = 6 is below `K_MIN_LARGE`, as the 5 us step's record is large, where the 5 us step's k = 15 gave 1.75
points per column and the frames left the pairs path of the drawing).
The compressed point count rounds down to a multiple of eight. At the same channel packing, an eligible raw record
carries roughly k times the payload of a compressed record. For CH1 at 10 us/div and 100,000 samples, the plan carries
200,000 bytes raw or 13,328 bytes at k = 15. The table gives planned payloads and batch caps.

| time base, Auto depth | record | k | bytes per frame | frames per batch (4 MB read) |
|---|---|---|---|---|
| 1 us/div, 1 ch | 14 k at 1.25 GSa/s | 3 | 28 k -> 9.4 k | 142 -> 426 |
| 2 us/div, 1 ch | 28 k at 1.25 GSa/s | 6 | 56 k -> 9.4 k | 71 -> 426 |
| 2 us/div, 2 ch | 14 k at 625 MSa/s | 3 | 56 k -> 18.8 k | 71 -> 213 |
| 5 us/div, 1 ch | 70 k at 1.25 GSa/s | 15 | 141 k -> 9.4 k | 28 -> 427 |
| 10 us/div, 1 ch | 100 k at 625 MSa/s | 15 | 200 k -> 13.3 k | 20 -> 300 |
| 5 us/div, 2 ch | 70 k at 625 MSa/s | 7, large frame | 141 k -> 20 k | 28 -> 199 |
| 10 us/div, 2 ch | 70 k at 625 MSa/s | 15 | 281 k -> 18.8 k | 14 -> 213 |
| 10 us/div, 4 ch | 35 k at 312.5 MSa/s | 7, large frame | 281 k -> 40 k | 14 -> 99 |
| 50 us/div, 1 ch | 100 k at 156 MSa/s | 19 | 200 k -> 10.5 k | 20 -> 380 |
| 100 us/div, 1 ch | 100 k at 62.5 MSa/s | 15, a played crop of a short record (`gains`) | 200 k -> 8.9 k (67 k played) | 20 -> 384 |
| the same, `acq.play_window = off`; 200 us/div and slower, 1 ch | 100 k at 62.5 MSa/s or less | not `gains`: 1 | 200 k (raw) | 20 |
| 1 ms/div, 1 ch, 1 M | 1 M at 62.5 MSa/s | 156 | 2 M -> 12.8 k | 2 -> the frame ring |

From `live_compression_plan_by_time_base` and `hw::compress_tests`. The frame ring (`max_frames`, 448 at 100 k
points) and the trigger rate bound the batch too: a 1 kHz signal at 10 us/div gives 1 frame per ms whatever the read
size.

Host, release, one core: decode + draw of one 10 us/div frame 117 us raw, 12.9 us compressed (ratio 0.11,
`perf_guard_compressed_frame`). Not measured on the unit.

## When it is on

All of these (`board::policy::compress::allowed`, `hw::live_compress`):

- `acq.compress` not `off` (the default; `OOS_COMPRESS=0` or empty also switches it off);
- time-domain display is Vectors or Auto. Dots On preserves individual sample positions and dwell weights by keeping
  the whole live batch raw. Auto uses the same factor policy as Vectors. Its real-sample marks appear at a spacing
  of at least 8 pixels, where the factor is already 1;
- not roll or scan (`hw::slow_mode`);
- plain edge trigger, Normal acquisition, not Single, no segments, no mask, no zones, no zoom, no Z input, no LA, every
  shown channel DC (or DC 50 ohm) without the 20 MHz limit: the conditions of the dense fast path (`Ui::fast_ok`) plus
  Single, segments and LA;
- nothing else reads the record on screen (`board::policy::compress::raw_consumers_off`): no protocol decoder, no math
  channel or FFT, the scope view (not spectrum, eye, power, Bode or step), DC trigger coupling (AC, LF and HF reject
  take the software trigger level from the frame's samples);
- the UI's own readers are off: protocol watch and XY publish `Shared::needs_raw`, which the acquisition thread
  honours (`hw::raw_for_ui`);
- at least `K_MIN` = 3 (12 samples per column), or `K_MIN_LARGE` = 7 (28 samples per column) where a raw frame is
  at least `LARGE_FRAME_BYTES` = 125 kB (`compress::k_min`: a 4 MB batch read holds at most 32 of them); record at
  most `MAX_DEPTH` = 1 M points. Deeper records keep the deep-memory read of `hw::batch_plan` (screen window raw, or
  the whole record compressed to ~625 k points);
- it gains (`board::policy::compress::gains`, "Where it gains" below): the record comes in faster than the raw read
  carries it (2 bytes a sample of each played channel x the sample rate above `READ_BOUND_BYTES_PER_S`, 200 MB/s),
  the raw record is longer than the frame checks decode (`CHECKED_POINTS_MAX`, 100 k points per channel), or the
  record lasts at most 2 ms (`CROP_RECORD_MAX_NS`) and its batch plays a crop that leaves out at least an eighth of it
  (`CROP_LEFT_OUT_DIV`, the played window on; "A played crop gains" below).

Why `K_MIN` is 3 ([ADR 0114](../adr/hardware/0114-the-live-compression-floor-is-3-for-short-records.md); since 2026-12-09, the maintainer's decision from the run below; 12 before): a compressed batch has
costs a raw one has not. It is not armed ahead (`acq.prearm`, see "What stays raw"), its newest frame is read a second
time raw every `RAW_PERIOD`, and the FPGA still plays every sample of the record (assumed); only the payload shrinks,
by k. On the DHO924S (2026-12-07, Dots Auto, free-running, the whole record played, records used per second with
compression on against `acq.compress = off`) k 3 lost 20 % (1 ch, 1 us/div, 14 k points: 5,698 against 7,091) and
k 15 gained 56 % (2 ch, 10 us/div, 70 k points: 760 against 486); hence the floor of 12, which read the short records
of k 3 to 11 raw. On 2026-12-09 the DHO924S ran main with #1022 (the locked cadence, merged since) and the floor
key, with `acq.play_window = on` (the default since, ADR 0113), Display Auto, 1 ch 1 us/div: with
`acq.compress.k_min = 3` it used 7,957 records/s at k 3, without the key (floor 12, k 1) 6,706 (+19 %), main
6,763 (+18 %); the fork's floor of 2 used 8,503 there. Dots On (`1ch-1us-dots`, display DOTS) stays raw: 5,739 records/s
without the key, main 5,923, unchanged by the floor. 1 ch 100 us/div was unchanged at k 1 (322 records/s, not `gains`). Dots On stays
raw at every floor (`allowed`), as in the fork, whose compression never runs in Dots.

How far that is known: **verified on the unit** only for 1 ch 1 us/div, one DHO924S, one run, with the played window
on and #1022's cadence (raw numbers in the run logs of that day). **Not yet measured** with the floor of 3: 2 and
4 channels, the other short records it now compresses (1 ch 2 us/div at k 6, 2 ch 2 us/div at k 3, short records on
the fine time base), k 3 with the played window off, and a second unit (the A/B on the DHO804 is still due).
`acq.compress.k_min = 12` with `acq.compress.k_min_large = 7` gives back the old floors ("Setting the floor").
2 ch 5 us/div and 4 ch 10 us/div (k 7) have large raw frames and compress from `K_MIN_LARGE` (below).

Why `K_MIN_LARGE` is 7 for large raw frames: what a compressed batch costs is paid per batch, what it buys is frames
per batch read. A large record leaves few raw frames to a batch read (4 ch 10 us/div: 281 kB, 14 a batch; 2 ch
5 us/div: 141 kB, 28), each with the batch's fixed costs. The fork's release v0.2.2 (`K_MIN` 2) compressed 4 ch
10 us/div at k 7 and used 887 records/s on the DHO924S (2026-12-08, parity gate, Dots Auto, compression and prearm
on), where this tree read it raw (the floor was 12) and used 478 in the same run. This tree's k 7 there: not yet
verified on hardware. Since `K_MIN` is 3 the large floor is the higher one; it stays 7 (the maintainer's decision of
2026-12-09), so a large record of k 3 to 6 (4 ch 5 us/div at k 3, the 5 us step at 2.1 us/div) stays raw as before:
k 3 on a large frame is not measured.

Where k 7 to 11 compresses on a large record (host plan, `settings`, every view `gains` admits): on the steps, 2 ch
5 us/div and 3 or 4 ch 10 us/div (k 7), and CH2, CH3 or CH4 alone at 5 us/div (they play as a pair, 141 kB a frame);
with a manual depth of 100 k or 1 M the same steps; with the fine time base every screen of k 7 to 11 on the 5 us to
200 us steps (for instance 1 ch 2.25-3.8 us/div on the 5 us step, 45-76 us/div on the 100 us step with two played
channels or more, 90-152 us/div on the 200 us step with three or four). With `K_MIN` = 3 a short record compresses
from k 3: 1 ch 1 us/div (k 3) and 2 us/div (k 6), 2 ch 2 us/div (k 3). Of the slow views that lost with the whole
record played, 1 ch 100 us/div compresses since its batch plays a crop of a short record ("A played crop gains"),
and stays raw with `acq.play_window = off`; 200 us/div and 1 ms/div at 100 k stay raw.

### Where it gains

The DHO924S run of 2026-12-08 (1 ch unless stated, 100 kHz square, Normal edge, Dots Auto, Auto depth; records used
a second, compression on against `acq.compress = off`, 15 s windows; three builds alike), with the raw read's bytes a
second of recording (2 bytes x channels of the play x sample rate):

| view | raw MB/s | record | k | on | off | on / off |
|---|---|---|---|---|---|---|
| 5 us/div | 2,500 | 70 k, 56 us | 15 | 1,858 | 1,193 | +56 % |
| 10 us/div | 1,250 | 100 k, 160 us | 15 | 1,137 | 785 | +45 % |
| 2 ch 10 us/div | 2,500 | 70 k, 112 us | 15 | 827 | 476 | +74 % |
| 50 us/div | 312.5 | 100 k, 0.64 ms | 19 | 685 | 508 | +35 % |
| 100 us/div | 125 | 100 k, 1.6 ms | 15 | 360 | 368 | -2.3 % |
| 200 us/div | 62.5 | 100 k, 3.2 ms | 15 | 169 (226 acquired) | 191 (247 acquired) | -11.5 % |
| 1 ms/div, 100 k | 12.5 | 100 k, 16 ms | 15 | 45 | 46 | -2 % (one record) |
| 1 ms/div, 1 M | 125 | 1 M, 16 ms | 156 | 29 of 29 | 19 of 37 (`filtered` 279) | +53 % |

The loss at 100 and 200 us/div is in the acquisition (226 against 247 acquired a second at 200 us/div), not in
`filtered` (844 against 834 in 15 s). The raw read carried 156 to 181 MB/s where it was the bound (compression off,
records acquired x frame bytes at 1 ch 5 and 10 us/div, 2 ch 10 us/div); at 125 MB/s and below the record length is
the bound, and the smaller payload buys nothing while a compressed batch keeps its costs. Which of them costs the
records is assumed, not measured: most likely that it is not armed ahead (`hw::prearm_keeps_replay`), so the next
batch's arm and pre-trigger fill (1.6 ms at 200 us/div) wait for the decode, at about 56 batches a second; the raw read
of the newest frame every `RAW_PERIOD` is at most 5 x 200 kB a second, under 1 % of the read; the compressed read is
13 k against 200 k bytes, not larger. Hence `gains`: compress where the raw bytes a second exceed
`READ_BOUND_BYTES_PER_S` = 200 MB/s (above the read's throughput, between the 125 MB/s that lost and the 312.5 MB/s
that gained), or where the raw record is longer than `CHECKED_POINTS_MAX`: the 1 M view at 1 ms/div acquired fewer
records with pairs (29 against 37), but raw its frames 0 and 1 cannot be checked and half of them are left out, while
its pairs (6.4 k points) are checked. Not measured yet and expected to gain by the rule: 2 ch 100 us/div (250 MB/s),
4 ch 200 us/div (250 MB/s). Those runs played the whole record; for a played crop see below.

### A played crop gains

The FPGA plays every sample it reads, pairs or not (assumed from the played window's gain), so the losses above were of
the whole record played. With the played window on (the default, ADR 0113) a batch of 1 ch 100 us/div or 1 ms/div at
Auto depth Extended plays the screen and its margins, 67 k of the 100 k samples (`crop`; 78 k with the margins of an
eighth of a screen, with which the 100 us/div numbers below were measured); at 1 ch 10 us/div the crop of 78 k raised
the records used a second by 27 % (973 -> 1,236, DHO924S, 2026-12-09; +20 % on a DHO804, "Played window" below). Since
[ADR 0116](../adr/hardware/0116-a-played-crop-lets-a-short-slow-record-compress.md) `gains` also admits a batch whose
played crop leaves out at least an eighth of its record (`CROP_LEFT_OUT_DIV`) when the record lasts at most 2 ms
(`CROP_RECORD_MAX_NS`).

The bound comes from the DHO924S (2026-12-10, two runs each, Display Auto, perf configuration, records used a second
against main d8bdf3928; cropped at k 15):

| view | main (raw) | cropped pairs |
|---|---|---|
| 1 ch 100 us/div (1.6 ms record) | 321-323 | 351 / 352 (+9 %); 354 / 355 in the first form |
| 1 ch 200 us/div (3.2 ms record) | 161 / 161 | 163 / 161 (+-0) |
| 1 ch 1 ms/div (16 ms record) | 46, pictures with a new record 96.6 % | 46 / 45 (+-0), 87-88 % |
| 1 ch 10 us/div, 4 ch 10 us/div, 1 ch 1 us/div | 1,263, 670, 8,004 (k 15, 7, 3) | unchanged |

Pictures 32.2-32.5 a second, late steps 0-0.26 %. With the bound 1 ch 1 ms/div reads k 1 again: 46, fresh pictures
96.6-96.8 %. The fewer records a screen step (30.8 ms) holds, the less the smaller payload buys against a compressed
batch's costs; only the 1.6 ms record gained, and 2 ms keeps it and leaves 3.2 ms raw. What compresses for its crop:

- CH1 alone at 100 us/div, Auto depth Extended or a fixed 100 k: k 15 (was 1); on the fine time base of that step k 7
  to 15 (assumed, not measured). 2 to 4 ch at 100 us/div compressed already (more than 200 MB/s raw);
- with a delay, the crop of the record `configure` places (`seq::placed_geometry`: moved by the delay, held to half the
  record), the one `batch_plan` plays (assumed, not measured). At 1 ch 100 us/div, Auto depth Extended, the crop is
  67 k up to 5 div, 73 k at 6 div, 80 k at 7 div and 84 k at 8 div, where the trigger point is the record's first
  (16 % left out): all compress (with the margins of an eighth of a screen 8 div played 89 k, 11 % left out, and
  stayed raw). At Auto depth Screen the screen and its margins hold 67 k of the 70 k points (5 % left out: raw), unless
  a delay of 6 div or more makes the record longer than the screen (87.5 k at 6 div, 73 k played: k 15);
- not: 200 us/div and slower (records of 3.2 ms and more), every view with `acq.play_window = off`, Dots On, Single.
  Every view that compressed before keeps its factor (host sweep of 597,780 settings).

The fork's release v0.2.2 compresses these views and the slower ones at k 15 without such a rule (and plays the whole
record): on the DHO924S (2026-12-10, records a second, Display Auto) 1 ch 100 us/div 446-451 against this tree's raw
322-324, 1 ch 1 ms/div 58 against 46. The way back is `acq.play_window = off` (this view then reads every sample, the
crop of every other view goes too) or `acq.compress = off`.

Frame 0 of a small batch (issue #220, `plan::frame0_left_out`) is kept when its edge is at the trigger point. The
edge check (`plan::edge_check`) judges frames of pairs on their points: an edge in the trigger's direction between two
samples always shows as one between two points, so a record at the trigger point is kept; a pair that holds an edge
of the other direction can show one too, so the check passes a little more than on raw samples. The window is 32 samples wide as on raw
samples, so for pairs of k samples it is `32 / k + 2` points (a frame of issue #5, whose edge lies about 90 samples
before the trigger point, stays out at every k; the widest offset kept is 79 samples at k 15 and 702 at k 156, the
granularity of the pairs). The check decodes the frame as read, so its size
limit (`FRAME1_CHECK_MAX`, 100 k points) counts the points read (`plan::read_points`): a 1 M record at k 156 is 6.4 k
points and is checked, where every sample is not. Until 2026-12-08 the check left frames of pairs unchecked, and
unchecked means left out: on the DHO924S (2026-12-08, 1 ch, 100 kHz square, Normal, used/s on against off) 1 ms/div
100 k lost every second record under `filtered` (23 of 45 against 46 of 46, -50 %), 1 ms/div 1 M -26 % (14 of 29
against 19 of 37), 200 us/div -12 %, 100 us/div -3 %, while 50 us/div gained 23 % and 1 ch 5 and 10 us/div 34 and
29 %, 2 ch 10 us/div 51 %. The simulated unit gives the same halving at 1 ms/div 100 k (20 of 40 records) and none
after the fix (`hw::liverun::compressed_slow_batches_keep_every_record_at_the_trigger_point`). The rerun with the fix
("Where it gains") left none out at 1 ms/div; 100 us/div and slower at 100 k read raw from then; 100 us/div compresses
again for its crop ("A played crop gains").

The live compression factor is 1 when admission fails. `hw::tests::modes_that_need_raw_frames_never_compress`
checks Single, zoom, FFT, math, decode, analyzer views, mask, zones, Peak, Average, High res, AC channel, 20 MHz,
trigger AC/LF/HF reject, non-edge trigger, segments, roll, scan, Z input, LA, protocol watch and XY. STOP keeps a raw
final frame (docs/fork/stop-exact.md).

## What stays raw

Every record the UI measures is raw. For compressed batches, at most once per `board::policy::compress::RAW_PERIOD` (200
ms) the acquisition thread plays the newest frame once more without compression (`seq::read_raw_again`, before the next
arm and before prearm; with the deposit workers after the batch went to them, as nothing arms a compressed batch ahead:
the read and its decode, some 2 ms on the DHO924S, made a step's batch late every fifth of a second, 16 % of Dots Auto's
steps under the locked cadence, 2026-12-09). That frame takes the newest frame's place in the queue. `acquire` makes the
record from it for measurements, cursors, FFT, decode, history and autoset. If the second read fails, the compressed
frame is used and the status line says so. A raw read after every batch cost 7-9 % of the frames at 1 channel, 1 and 100
us/div (unitlab round 2). A raw read once per 200 ms adds a few reads a second.

Between two raw records the newest record is of pairs. While running the UI does not measure those
(`compress::hold`): the measurement shown stays that of the last raw record, so every value belongs to one record and
the statistics count each raw record once; measurements update up to 5 times a second. A raw record that comes while
the background worker is busy, or behind a newer pair frame in the same step, is kept for the worker
(`meas_bg.pending`), so a pair record never takes its place; only while pair frames come, so a view whose frames are
all raw (compression allowed, factor 1) copies no record. STOP on a pair record asks the
thread for the final frame raw (docs/fork/stop-exact.md: `final_replay` reads the whole newest frame of the last batch
raw), so the record left on screen is raw; views read again as pairs after it are drawn while that raw record stays
the one measured. Batches of the live compression are not armed ahead (`acq.prearm`), so that read is always possible;
with `acq.flow` (ADR 0121, on by default since ADR 0122) they are in the Auto sweep, unless a STOP is asked or the deep
measurements want a window of the record: the periodic raw read of the newest frame takes its bytes before the next
batch is armed and decodes them after the feed, and a STOP that finds a batch armed ahead reads it first and holds on
the next pass, so the record it keeps is read raw from the ring as without the switch.

The compressed frames are only drawn. `drawpipe::draw_frame` sends a frame of the live compression (`compress::live`:
envelope, not roll or scan, at most 1 M deep) through the dense path: trigger refinement on the pairs with an even
smoothing length (`compress::smooth_len`, whole pairs), then `compress::deposit_pairs` (per column the span of the
pairs whose centre lies in it, joined to the nearest end of the last pair before it; in dots mode no join). The
per-frame statistics skip these frames, both those of the deposit workers (`framestats`) and those of the fast path
(`Ui::fast_draw_all`, which also leaves out Mean, RMS, Std dev and AC RMS of deep pairs); the raw newest frame of each
batch counts through the record path.

Min/max pairs preserve extremes and discard individual sample positions and dwell weights. A newest-record raw
reread restores only that record. In a synthetic CH1 batch at 10 us/div and 625 MSa/s, both earlier Dots On records
deposited spans at factor 15 before the admission fix. All three raw records now match their reference pixel positions
and weights exactly. The separate deep-memory read still applies above 1 M points.

## Setting the floor

The floors `K_MIN` = 3 and `K_MIN_LARGE` = 7 are what this tree decided from the DHO924S runs above, not final
numbers: the fork's release v0.2.2 compressed from k 2, and the measurements of k 3 disagreed (-20 % on 2026-12-07,
without a crop and free-running; +19 % against the floor of 12 in Display Auto on 2026-12-09, with the played window and #1022's
cadence, at 1 ch 1 us/div only). The floors can be set, to measure other views and the second unit, or to go back:

| key in /oos/system.conf | environment variable (oos-ui alone) | meaning |
|---|---|---|
| `acq.compress.k_min = N` | `OOS_COMPRESS_K_MIN` | N is the floor of both short and large raw frames |
| `acq.compress.k_min_large = M` | `OOS_COMPRESS_K_MIN_LARGE` | M is the floor of large raw frames (`LARGE_FRAME_BYTES`), over `acq.compress.k_min` |

- Without a line the floors are `K_MIN` and `K_MIN_LARGE` (3 and 7). The variable wins over the file, the
  settings file over the image defaults, the last line over earlier ones.
- A whole number is held to 2 to 16383 (`K_SET_MIN`, `K_MAX`): a point stands for at least two samples, and the
  register holds 14 bits of k. `acq.compress.k_min = 2` is the fork's v0.2.2 behaviour; `acq.compress.k_min = 12`
  with `acq.compress.k_min_large = 7` the floors of this tree before 2026-12-09.
- Anything else (empty, a sign, a fraction, text) is left out with one line on stderr at the start
  (`oos-ui: acq.compress.k_min = "abc" ignored, not a whole number`); the default stays. It never stops the scope.
- Read once at the start, like the other switches. `acq.compress = off` still switches the whole compression off, and a
  view still has to be eligible (`When it is on`: `allowed`, `gains`, `MAX_DEPTH`); the floor only moves the factor from
  which an eligible view compresses (`policy::compress::floors_from`, `k_min`, `k_for`). The reading of the key is
  verified on the host; on the unit `acq.compress.k_min = 3` gave k 3 at 1 ch 1 us/div (DHO924S, 2026-12-09).

## Played window

Unless `acq.play_window = off` in system.conf (or `OOS_PLAY_WINDOW=0`, or empty; `OOS_PLAY_WINDOW=1` switches it on
over a file that says off) a compressed batch plays a crop of its record instead of the whole one
(`hw::settings::play_window`, `policy::compress::crop`; registers and rules in
[record-play.md](../protocols/record-play.md) 3.4): the screen of the record's time base with a margin on each side,
widened to the same margin around the trigger point, the first point on the 8 x k grid so the pairs are those of the
whole record, and the length in whole groups of 8 x k samples (the FPGA sends whole groups of 8 points). The margin is
what the drawing of the crop reads beyond its screen (`policy::compress::crop_margin`): the near window of the
software trigger (`oos_dsp::edges::near::near_span` of the screen's column, `wave::near_col`: 16 columns and 64 points
each side of the hardware point), its smoothing (at most four columns and two points, on a map of at least 256
columns) and a pair for the line into the first and last columns; a cropped frame (`compress::cropped`) takes its edge
in that window alone (`wave::trig_near_only`), so its screen never moves past the crop, and without an edge there the
hardware point stands (counted triggered in Normal and Single, not in Auto, as a frame read at the full rate,
[trigger.md](../protocols/trigger.md) 7). At 1 ch 10 us/div (100 k points, 625 MSa/s, k 15) the margin is 148 points
(2,220 samples) and the crop 67,080 of the 100 k samples a frame (16,440 to 83,520); at 4 ch 10 us/div (35,160 points
at 312.5 MSa/s, k 7) 1,036 samples and 33,376 of 35,160 points; at 1 ch 5 us/div 66,960 of 70,312, at 1 ch 1 us/div
13,392 of 14,064, at 1 ch 50 us/div 83,904 of 100,000. What is outside the crop is not read for that batch.

Why the margin is that window (since 2026-12-10; an eighth of a screen each side, at least 4096 samples, before): every
compressed batch is armed after the one before was read (not ahead, `hw::prearm_keeps_replay`) and the FPGA plays every
sample of what it reads, so at equal k the records a second follow the samples a record plays. On the DHO924S
(2026-12-10, Display Auto, perf configuration, records acquired a second; the fork's batches from its status line) this
tree read 1 ch 10 us/div at 1,321 a second with crops of 78,142 samples and the fork's release v0.2.2 at 1,587 with
crops of about 67 k (its margins: about the same near window, smoothing and reach), 4 ch 10 us/div 733-745 with the
whole record of 35,160 (the margins of 4096 left no crop) against 892 (crops of about 33.3 k, 19 records a batch read in
18.2 ms, some 0.96 ms a record). A read of about 9 ns a sample played and 0.07 ms a record besides fits both 1 ch rates
(1,236 used a second at 78 k against 973 at 100 k on 2026-12-09); with it the crop of 67 k reads about 1,500 records a
second at 1 ch 10 us/div, +13 to +15 % (assumed from that fit, **not yet measured with this code**). 4 ch 10 us/div
gains some 5 % within its batches, 1 ch 1 us/div some 4 %, 1 ch 5 us/div some 4 % (no crop before, nor at Auto depth
Screen, where the screen and the old margins filled the record); raw views and deep records are unchanged. New crops
besides the narrower ones (this tree played 3 and 4 channel crops before only at 50 to 200 us/div, k 15 and 19, Auto
depth Extended): 3 and 4 channels at 10 us/div at k 7, read at the full rate (312.5 MSa/s), and at 20 us/div; 1 channel
from 1 us/div (k 3) to 5 us/div and 2 channels from 2 us/div (k 3) to 10 us/div; Auto depth Screen from 1 us/div to 200
us/div wherever it compresses. None of them is **verified on hardware** yet (the fork's release plays a crop at 4 ch 10
us/div). The other 65 records a second of the gap at the 10 us views were frames 0 and 1 of every batch, left out unseen
in a long batch (issue #5), which the fork keeps once the settings stand. Since 2026-12-10 (ADR 0118) this tree keeps
them too, in batches of up to 128 frames, where their edge is at the trigger point (the batch path:
[acquisition-start.md](../protocols/acquisition-start.md), "Frames 0 and 1 of a batch"): on the DHO924S 4 ch 10 us/div
used 756-759 records a second against 701-708, 1 ch 100 us/div 442-445 against 388-389, 1 ch 10 us/div 1,561-1,571
against 1,524-1,530 (verified on the unit). With `acq.frame0 = drop`, `acq.read_lead = on` (opt-in, not yet verified on
a unit) no longer plays and reads them instead: at 4 ch 10 us/div the two cost 1.9 ms of each 30.8 ms step.

The whole record stays for everything else: STOP (the raw read of the newest frame and the views after it), the
periodic raw read for the measurements (`seq::raw_settings`), Single, segments, average, LA, zoom and records above
1 M points, which never compress live. A crop `seq::crop_ok` refuses is read as the whole record and counted in
`:SYSTem:STATe?` (`play ... refused`).

On by default since 2026-12-09 (ADR 0113). **Verified on the unit**, the DHO924S, 2026-12-09: a RAM build of main at
the head of #1022 (4871476fb), the perf configuration (`acq.compress`, `acq.prearm` and `perf.place` on), with
`acq.play_window` off against on, three runs of 12 s per view:

| View | switch off | switch on |
|---|---|---|
| 1 ch, 10 us/div (k 15) | 973 records used/s | 1,236 (x1.27), crop `lo 10920 n 78142 k 15`, `refused 0` |
| 4 ch, 10 us/div (k 7) | 585 | 584 (x0.998), no crop |

(medians of the three runs). The pictures of a STOP (10 us/div, an offset of 20 us, 5 us/div) and of a Single are the
same as in the off phase: 949 of 949 columns (821 of 949 at 20 us/div, in the off phase as well, where the record does
not cover the screen). No read time-out (`dma timeouts` 0) through STOP and Single. The bench check
`playwindow.py` passed 26 of 26 checks. A second scope, a DHO804, measured by the co-maintainer (stock FPGA image, MSI
on, two runs per view, switch off against on): 1 ch 10 us/div 1,131 -> 1,357 (+20 %), and no view slower (1 ch 1 us/div
and 100 us/div, 4 ch 10 us/div and 1 us/div level within 1 %).

**Not measured:** 1 ch 100 us/div and 1 ms/div on the DHO924S with this switch (an earlier measurement for another change
showed +4 % and -4 %, not a measurement of the switch), and long runs. **Not yet verified on hardware:** other views and
models (other depths, a delay far from the trigger), and the flicker of live pictures with the crop.

The switch also decides the factor of 1 ch 100 us/div: its played crop is what lets it compress (`gains`, "A played
crop gains" above), so with `acq.play_window = off` it reads every sample.

## Named constants (correct them from the unit test)

| constant | where | value | meaning |
|---|---|---|---|
| `BLOCK_K` | `hal/src/dho/pairs.rs` | 2 | a pair is min and max of the same 2k samples (1: min of k samples, max of the next k) |
| `ORDER` | `hal/src/dho/pairs.rs` | `Time` | the two points of a pair in the order the extremes first occur |
| `LAYOUT.shift` | `hal/src/dho/pairs.rs` | 0 | points aligned with the record |
| `POINTS_PER_COLUMN` | `ui/src/compress.rs` | 4 | sets k = floor(samples per column / 4) |
| `SCREEN_COLUMNS` | `ui/src/compress.rs` | 1000 | columns k is computed for |
| `K_MIN`, `K_MAX` | `ui/src/board/policy/compress.rs` | 3, 16383 | smallest k of a short record (DHO924S 1 ch 1 us/div, Display Auto, played window: k 3 7,957 records/s against 6,706 raw); 0x1170 bits 13:0 (`seq::COMPRESS_K_MAX`) |
| `K_SET_MIN` | `ui/src/board/policy/compress.rs` | 2 | smallest floor `acq.compress.k_min` can set (the largest is `K_MAX`) |
| `K_MIN_LARGE`, `LARGE_FRAME_BYTES` | `ui/src/board/policy/compress.rs` | 7, 125 kB | smallest k where a raw frame is that large (at most 32 a 4 MB batch read) |
| `RAW_PERIOD` | `ui/src/compress.rs` | 200 ms | least time between two raw reads of a compressed batch's newest frame |
| `MAX_DEPTH` | `ui/src/compress.rs` | 1 M | deepest record of the live compression |
| `READ_BOUND_BYTES_PER_S` | `ui/src/board/policy/compress.rs` | 200 MB/s | raw bytes a second of recording above which compression gains (read 156-181 MB/s) |
| `CHECKED_POINTS_MAX` | `ui/src/board/policy/compress.rs` | 100 k | longest raw record whose frames 0 and 1 are checked (`FRAME1_CHECK_MAX`); longer ones compress at any rate |
| `CROP_LEFT_OUT_DIV` | `ui/src/board/policy/compress.rs` | 8 | a played crop gains when it leaves out at least 1/8 of the record (Auto depth Extended: 22 %; at a delay of 8 div at 100 us/div: 11 %) |
| `CROP_RECORD_MAX_NS` | `ui/src/board/policy/compress.rs` | 2 ms | longest record whose played crop gains (100 us/div, 1.6 ms: +9 %; 200 us/div, 3.2 ms: +-0; 1 ms/div, 16 ms: no gain) |

Hardware guards in `hal/src/dho/seq.rs`: `compress_word` never writes the enable bit with k = 0 (the read stalls) and
clamps k to 16383 (larger values wrap); `compress_k` keeps k <= memsel / 8; `compressed_len` asks for the most
multiples of 8 points with points x k <= memsel. The FPGA delivers exactly 0x11f0 points and waits for samples until it
has them: the stock rounding up asked for 3912 points at k = 256 at 1 M (1 001 472 samples, the window holds 1 000 584)
and the c2h read of 7824 bytes timed out on the unit; k = 128 asked 1 000 448 and fitted. So neither the small read
nor k itself: the length. Now 3904 points at k = 256.

The drawing needs only `PAIR` = 2 (points 2i and 2i + 1 form a pair). `BLOCK_K` decides whether a glitch survives:
with 1, an extreme in the half of a block whose point holds the other extreme is lost. If the unit shows `BLOCK_K` = 1,
set `POINTS_PER_COLUMN` so that a column still holds whole blocks and note the glitch loss here; or keep compression
off.

## Evidence

| claim | level |
|---|---|
| 0x1170 = 0xc0000000 \| k compresses the play to ceil(memsel / k) points, aligned, alternating low/high | unit, k = 4 at 1 M (acquisition-start.md); time axis exact for k 16..200 at deep records |
| pair = min and max of 2k samples from the window start, in time order | unit, 100 % of the points for k 3, 4, 15, 16, 64, 128, 1 and 2 ch (unitlab round 2); assumed: k up to 16383, k = 0 stalls |
| k = 256 at 1 M time-out = TX length beyond the window | inferred from the sample counts above; unit re-test pending |
| a frame of the ring can be played again after a batch read | unit: the raw replay returns the same record (round 2) |
| k down to 3 (1 us/div) | unit (round 2) |
| picture of pairs = software min/max of the raw record | host model only |
| wfm/s and CPU | unit round 2, raw read every batch: 2 ch 10 us/div 341 -> 409 frames/s, drops 18 -> 0, A53 92 % -> 23 %; 1 ch 1 and 100 us/div -7 to -9 %. With `RAW_PERIOD`: not measured in this tree |
| procedure steps 2, 6, 7 | unit, a DHO804, 2026-11-13 (fork rounds 5 and 8, release v0.2.2): `compress-check` PASS at k 4, 16, 64, 256 and with 2 ch, k = 256 at 1 M without time-out; 1 ch 10 us/div 451 -> 502-510 frames/s, 2 ch 10 us/div 354 -> 436 (0 drops), 1 us/div level, A53 ~85 % -> ~16 % |
| fall-backs (step 8) | unit, a DHO804, 2026-11-13 (fork round 8): `compress k 1` in Peak, Average, HiRes, AC, 20 MHz, trigger AC/LF reject, zoom, FFT, decoder, spectrum, mask, zone, segments, XY, Single |
| played window (`acq.play_window`) | unit, the DHO924S, 2026-12-09, RAM build at the head of #1022, off against on: 1 ch 10 us/div 973 -> 1,236 records used/s (x1.27), no crop refused, STOP and Single as with the switch off, 4 ch 10 us/div level (585 -> 584); a DHO804 (co-maintainer): 1 ch 10 us/div +20 %, no view slower; 1 ch 100 us/div and 1 ms/div, long runs, other depths and delays: not measured |
| default on with this tree's code (DHO924S) | unit 2026-12-08 at head 05b4662ca: gains from 5 to 50 us/div and at 1 ms/div 1 M, losses at 100 and 200 us/div ("Where it gains"); the `gains` rule that leaves those raw: not yet verified on hardware |
| a played crop gains (ADR 0116) | unit, DHO924S 2026-12-10, two runs each, cropped at k 15 against main raw: 1 ch 100 us/div 351/352 against 321-323 (+9 %; 354/355 in the first form), 1 ch 200 us/div 163/161 against 161/161 (+-0), 1 ch 1 ms/div 46/45 against 46 with fresh pictures 96.6 % -> 87-88 % (hence `CROP_RECORD_MAX_NS` = 2 ms; with a bound, 1 ms/div k 1, 46, 96.6-96.8 %); 1 ch 10 us/div, 4 ch 10 us/div, 1 ch 1 us/div unchanged. The fine time base and a delay at 100 us/div: assumed, not yet verified on hardware |
| floor 3 for short records (`K_MIN`) | unit, DHO924S 2026-12-09, main 900ebbe48 with #1022 and this change's key, `acq.play_window = on`, Display Auto: 1 ch 1 us/div k 3 7,957 records/s, k 1 6,706 (main 6,763, the fork 8,503), Dots On raw 5,739 (main 5,923); 1 ch 100 us/div k 1, 322. Not measured: 2 and 4 ch, other time bases, the played window off, a second unit (DHO804) |

## Host tests

- `hal/src/dho/pairs.rs`: the layout model, glitch survival for 2k blocks and loss for k blocks, `check` finds the
  layout (block, order, shift -1) a read was made with at k = 4, 16, 64, 256.
- `hal/tests/compress_raw_again.rs`: FPGA model (`seg::sim::Engine`, compression added): a compressed batch, then the
  newest frame raw; frame index, length, 0x1170 back to off, compressed points equal the model of the raw read.
- `ui/src/compress.rs`:
  - aligned columns: pairs per column equal the software min/max of the raw record within one code (exact here),
    square, noisy square, sine, k = 4, 16, 64, 256;
  - unaligned (970 columns, fractional samples per column, three trigger phases): each column lies within the raw
    column widened by half a block and covers the raw column narrowed by half a block;
  - single-sample glitch, up and down, at four positions per k: in its column's range and lit in the picture, only in
    that column and its neighbours;
  - picture of `deposit_pairs` = `fastdraw::deposit` of the raw record within one row per column (square, sine);
  - end to end through `draw_frame` (decode, trigger on pairs, deposit), 10 us/div, k = 15: at most 4 of 970 columns
    differ by more than one row (host 0, 2, 4; the record path drew 8 to 13 differently), dots and lines;
  - k by time base, smoothing length, opt-in parsing, model conditions;
  - `perf_guard_compressed_frame` (ignored, `tools/perf-guard.sh`): compressed frame <= 0.25 x raw frame.
- `ui/src/board/dho/hw/liverun.rs` `the_edge_check_judges_min_max_pairs` and
  `compressed_slow_batches_keep_every_record_at_the_trigger_point`: frame 0 of a batch of pairs is checked at the
  trigger point; at 1 ms/div, 100 k and 1 M points, the loop on the simulated unit leaves no record out with
  compression on (it left out every second one before) and never more than with it off.
- `ui/src/board/dho/hw/tests.rs` `live_compression_plan_by_time_base`: k, frame bytes and frames per batch from 5 us/div to
  1 ms/div, 1 and 2 channels; off at 100 ns/div, in Single, above 1 M. `hw::compress_tests`: the floors by frame size,
  k 3 at 1 ch 1 us/div and 2 ch 2 us/div, k 6 at 1 ch 2 us/div, 4 ch 5 us/div raw.
- `live_compression_dots_match_raw_in_every_batch_record`: plans and draws three synthetic records, with a raw
  reference for each Dots On record and compressed Auto and Vectors controls.
- `live_compression_auto_marks_require_raw_at_every_supported_view`: checks every timebase and depth for one through
  four enabled channels, including sparse Auto marks and the deep-memory cutoff.
- `ui/src/ui.rs` `statistics_of_the_fast_path_leave_out_what_pairs_cannot_give`: frames of the fast path add Max but
  not Mean or Std dev of deep pairs, and nothing of live-compression pairs.
- `fpgad/src/dho/compcheck.rs`: the report names PASS, a different layout, or FAIL.

## On-unit verification

Read-only for storage: nothing is written to the card except /oos/system.conf in step 6. A shell on the unit (SSH).
Probe on the 1 kHz compensation output, CH1 and CH2 on the same probe or a second probe, 1 V/div.

1. Stop oos-ui: `touch /tmp/oos-ui.off`, then stop the process; keep `/tmp/oos-ui.args` for the restart.
2. Pair layout, same record, CH1, 10 ms/div (1 kHz square, 100 periods), Auto trigger on CH1 (default level 1.5 V). For each k:

   ```
   for k in 4 16 64 256; do
     oos-fpgad run --tdiv 1e-2 --depth 1000000 --all --compress $k --raw-too --out /tmp/c$k.bin --execute
   done
   ```

   Each run writes `/tmp/c$k.bin` (compressed) and `/tmp/c$k.bin.raw` (the same frame raw). Copy both to the host and
   run `oos-fpgad compress-check /tmp/c$k.bin.raw /tmp/c$k.bin --k $k` (or on the unit).
   - PASS for every k: the constants stand.
   - LAYOUT DIFFERS: set `pairs::BLOCK_K`, `ORDER`, the shift as reported, rerun the host tests, repeat.
   - FAIL: the raw replay does not return the same record (compare the edge positions of `.raw` and the compressed
     read x k), or k is not honoured at that size. Then compression stays off; note the k where it breaks (`K_MAX`).
3. Small k and the live geometry: repeat step 2 with `--tdiv 1e-6 --compress 3` and `--tdiv 1e-5 --compress 15`
   (Auto depth, the factors oos-ui uses at 1 and 10 us/div).
4. Two channels: `--mask 3` at 10 ms/div with k = 16 and 64, `compress-check ... --mask 3`: both channels PASS
   (interleave of compressed points).
5. Glitch: a pulse source with a narrow pulse (generator option if fitted, or a 20 ns pulse into CH1) at 1 ms/div, k =
   64: the compressed read holds the pulse top in the pair of its block (`compress-check` covers it when the pulse is
   in the compared middle of the record). Without a pulse source: skip and leave the glitch claim at host level.
6. Waveform rate before / after (the batch draw path, ADR 0059). Select Vectors for both runs. Per time base
   1 us, 10 us, 100 us/div, 1 and 2 channels, Auto depth, probe comp on CH1 (CH2), Normal trigger, read
   `:SYSTem:STATe?` twice 10 s apart
   (frames acquired / used per second) with `acq.compress = off`, then with the line removed (the default) and a
   restart.
   Record: frames per batch (`acquire_batch` log line), acquired/s, used/s, dropped/s, CPU of oos-ui (`top -H -d 1`).
7. Picture: at 10 us/div with probe comp on CH1, record applied depth, sample rate and `compress k` with
   compression on. Dots On should report 1 and preserve individual dot positions and weights in the earlier records
   as well as the newest. Compare those deposits with their raw samples. Auto and Vectors should report the same
   factor above 1 in an eligible view. Compare their pictures with compression disabled for edge columns and
   flat-top thickness. Then STOP: measurements (Vpp, Vavg, Freq) should agree with and without compression, and
   `:WAV:DATA?` in RAW mode should return the full record. The earlier form of this step (pictures with lines and
   dots, STOP measurements) passed on a DHO804 2026-11-13; the Dots On and Auto parts are pending on hardware.
8. Fall-backs: select Vectors in a compression-eligible view. Before each switch, confirm that `compress k` in
   `:SYSTem:STATe?` (the factor of the last batch read) is above 1. Enable zoom, the mask test, Single, Peak, the
   20 MHz limit and roll one at a time, restoring the eligible view between checks. After each switch, the factor
   should drop to 1 and /tmp/oos-ui.log should show no `raw read of the newest frame` errors.

Record the results here. Steps 2, 6 and 7 passed on a DHO804 on 2026-11-13 (fork rounds 5 and 8); the default was
flipped on 2026-12-07.

## Unit run with the default on

For the next combined run on the DHO924S, with no `acq.compress` line in /oos/system.conf (the default), probe comp
on CH1 (and CH2), Normal edge trigger, Auto depth:

1. Display Auto and Vectors, each at 2 ch 10 us/div, 1 us/div and 200 ns/div: `:SYSTem:STATe?` twice 10 s apart,
   records acquired and used per second and the drop counters, and `compress k` (above 1 at 10 us/div and, with
   `K_MIN` = 3, at 1 ch 1 us/div; 1 wherever k would be below `K_MIN`, as at 200 ns/div). Ran 2026-12-07 with
   `K_MIN` = 2: 1 ch 1 us/div (k 3) lost 20 %, hence `K_MIN` = 12; on 2026-12-09 k 3 gained there with the played
   window (`K_MIN` = 3 since). The rerun sweeps 1 ch at 200 ns, 500 ns, 1, 2, 5 and 10 us/div and 2 ch at 1 and
   10 us/div, with the played window on and off. The same with `acq.compress = off` and a
   restart, for the comparison with the DHO804 figures under Evidence.
2. Dots On at the same settings: `compress k 1`, the same records/s as with `acq.compress = off` (nothing changes).
3. The flicker meter (`flicker-meter.py`, pull request #938 until it is merged) in the gate view, compression on
   and off: no more flicker with it on.
4. Step 8 above (fall-backs to `compress k 1`) and no `raw read of the newest frame` errors in /tmp/oos-ui.log.
5. The slow time bases (after the 2026-12-08 runs, "Where it gains"): 1 ch 5, 10, 50, 100, 200 and 500 us/div with
   Auto depth and 1 ms/div with 100 k and 1 M points, 2 ch 10 and 100 us/div, on against off: used/s, `compress k`
   and `filtered` of `:SYSTem:PIPeline:COUNt?`. Passes when every view uses at least as many records with it on
   (within the 2 % spread) and `filtered` is no higher; 1 ch 100 us/div at 100 k reads `compress k 15` with the
   played window on and `compress k 1` with `acq.play_window = off`; 200 us/div and slower at 100 k read
   `compress k 1`. 1 ch 100 us/div on the fine time base and with a delay of 3 and 7 div against
   `acq.play_window = off`: records a second, pictures a second (32.5 within 1 %), the share of pictures with a new
   record, late steps under 1 %.
6. The played window (default on, "Played window" above), with no `acq.play_window` line, against `acq.play_window =
   off`: `:SYSTem:STATe?` shows `play lo L n N k K refused R` with R = 0 and K = `compress k` in a view that crops
   (1 ch 10 us/div), the records a second within 3 % at 4 ch 10 us/div, a STOP, a pan and zoom of the stopped
   record and a Single draw the whole record, and `dma timeouts` stays 0.

## Risks and open points

- Measurements follow at up to 5 a second while compressed (`RAW_PERIOD`), not per record.
- The mask unit's compression 0x1184 (`hal/src/dho/mask.rs`) is written with a 28-bit k (records / 1000 columns, up to
  125 000 at 125 M). If 0x1184 has the 14-bit field of 0x1170, k above 16383 wraps there. Not changed here.
- Time-ordered pairs carry which extreme came first; the trigger refinement on pairs does not use it yet (it averages
  pairs, good to about a pair).
- Trigger refinement on pairs is good to about one pair (a quarter column): an edge can move by one column between
  frames, a slightly wider edge in persistence than raw at the same rate.
- The Settings change (k) depends on the model, so toggling a raw-only feature reconfigures the acquisition, as any
  settings change does.
- Deep-memory envelope frames (> 1 M) still go to the record path and to `framestats`, which measures Vavg/RMS on
  their min/max points: an existing inaccuracy, not changed here.
