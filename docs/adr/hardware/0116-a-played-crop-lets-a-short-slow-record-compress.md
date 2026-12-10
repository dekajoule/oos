# ADR 0116: a played crop lets a short slow record compress

- Status: proposed
- Date: 2026-12-10
- Category: hardware

## Context

ADR 0110 turned the live compression on by default where `policy::compress::gains` says it gains: the raw read cannot
keep pace with the recording (more than 200 MB/s of raw samples), or the raw record is too long for the frame checks.
That rule came from a DHO924S run of 2026-12-08 in which the whole record was played and compression lost at 1 channel
100 us/div, 200 us/div and 1 ms/div at 100 k points (-2.3 %, -11.5 % and -2 % records used a second). Those views have
been read raw since.

Two things have changed since. The played window (ADR 0113, on by default) makes a compressed batch play only the
screen and its margins, about 78 % of a record at Auto depth Extended; the FPGA plays every sample it reads, pairs or
not, and that crop raised 1 channel 10 us/div by 27 % records used a second on the DHO924S. And the fork's release
v0.2.2, which compresses these views at factor 15 with no such rule (the whole record played), is ahead of this tree
there: on the DHO924S (2026-12-10, records a second, Display Auto) 1 channel 100 us/div 446-451 against 322-324
(0.71-0.73), 1 channel 1 ms/div 58 against 46 (0.79-0.81). The ratios are measured after the locked cadence (#1022),
the played window default (#1043) and the compression floor of 3 (ADR 0114).

The rule was measured on the DHO924S on 2026-12-10 (two runs each, Display Auto, records used a second against main
d8bdf3928, cropped at k 15):

| view | record | main (raw) | cropped pairs |
|---|---|---|---|
| 1 channel 100 us/div | 1.6 ms | 321-323 | 351/352 (+9 %), also 354/355 in the first form |
| 1 channel 200 us/div | 3.2 ms | 161/161 | 163/161 (+-0) |
| 1 channel 1 ms/div | 16 ms | 46, pictures with a new record 96.6 % | 46/45 (+-0), 87-88 % |

1 channel 10 us/div, 4 channels 10 us/div and 1 channel 1 us/div were unchanged. The fewer records a screen step
(30.8 ms) holds, the less the smaller payload buys against the costs of a compressed batch (not armed ahead, the raw
read of the newest frame every 200 ms): only the 1.6 ms record gained.

## Decision

A view whose compressed batch plays a crop that leaves out at least an eighth of its record (`CROP_LEFT_OUT_DIV`), and
whose record lasts at most 2 ms (`CROP_RECORD_MAX_NS`), gains (`gains(raw_bytes_per_s, memsel, played, record_ns)`), in
addition to the two reasons of ADR 0110. The factor is that of `k_for` with the floors of ADR 0114; Dots On and the
other conditions of `allowed` still keep a view raw. `acq.play_window = off` brings back the whole record and with it
the raw read of these views. Like ADR 0110 and ADR 0114, the default is the owner's decision; it rests on the one view
measured to gain.

## Alternatives

- The fork's rule: compress wherever the factor reaches the floor, the whole record played. It adds every crop-less
  slow view and the long records, where compression lost (whole record) or gained nothing (200 us/div and 1 ms/div,
  cropped).
- Count any crop at any record length (#1044, and the first head of this record's pull request): a delay that puts
  the trigger point at the record's start (Auto depth Extended, 8 div at 100 us/div) leaves a crop of 89 % of the
  record, a batch that plays almost the whole record compressed; and at 1 ms/div the crop bought no records and cost
  fresh pictures.
- A bound of 4 ms (the second head): also compresses 1 and 2 channels at 200 us/div, which gained nothing on the unit.
- Make the rule opt-in until every view it reaches is measured (ADR 0010): the measured view gains 9 %, and the views
  it reaches besides are of the same record (below); the owner keeps it on by default.
- Name the time base (100 us/div): a rule by the knob, not by what the batch costs; the record length is what decides
  how many records a step holds, whatever the channels, the depth or the fine time base.

## Consequences

- CH1 alone at 100 us/div, at Auto depth Extended or a fixed 100 k depth, now reads pairs at k 15 (the fine time base
  of that step at k 7 to 15). At Auto depth Screen the screen fills the record and no crop is played, unless a delay
  of 7 div or more makes the record longer than the screen. 2 to 4 channels at 100 us/div compressed already (more
  than 200 MB/s raw). 200 us/div and slower stay raw (records of 3.2 ms and more). Every view that compressed before
  keeps its factor (a host sweep of 597,780 settings: none changed), and Dots On stays raw.
- The crop counted is that of the record `configure` places, moved by the delay and held to half the record
  (`seq::placed_geometry`), the one `batch_plan` plays.
- `acq.play_window` now also decides the factor of this view; a crop `seq::crop_ok` refuses is no gain.
- A slower view is a candidate for a larger bound only with a measurement that gains.

## Verification

How each fact is known (ADR 0015):

- **Verified on the unit** (DHO924S, 2026-12-10, the table above): 1 channel 100 us/div +9 % at k 15; 200 us/div and
  1 ms/div no gain cropped, hence the bound of 2 ms; with the bound, 1 channel 1 ms/div 46 at k 1 and fresh pictures
  96.6-96.8 %. The crop's gain at 1 channel 10 us/div (ADR 0113, DHO924S and DHO804). The fork's records a second at
  1 channel 100 us/div and 1 ms/div.
- **Assumed, not yet verified on hardware:** the fine time base of the 100 us/div step (the same record, a factor of
  7 to 15) and a delay at 100 us/div (the same record, the crop moved), both of the register sequences and read-out of
  the measured view; a second unit.

## References

- [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md),
  [ADR 0110](0110-live-compression-is-on-by-default-where-the-policy-gains-from-it.md),
  [ADR 0113](0113-the-played-window-of-the-live-compression-is-on-by-default.md),
  [ADR 0114](0114-the-live-compression-floor-is-3-for-short-records.md)
- `ui/src/board/policy/compress.rs` (`gains`, `CROP_LEFT_OUT_DIV`, `CROP_RECORD_MAX_NS`),
  `ui/src/board/dho/hw/settings.rs` (`live_compress`, `live_crop`), [docs/fork/compress.md](../../fork/compress.md)
  ("A played crop gains")
- Pull request #1087 (replaces #1044)
