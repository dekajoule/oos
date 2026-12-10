# ADR 0115: a played crop lets a slow view compress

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
v0.2.2, which compresses these views at factor 15 with no such rule, is ahead of this tree there: on the DHO924S
(2026-12-10, records a second, Display Auto) 1 channel 100 us/div 446-451 against 322-324 (0.71-0.73), 1 channel
1 ms/div 58 against 46 (0.79-0.81). The ratios of today are measured after the locked cadence (#1022), the played
window default (#1043) and the compression floor of 3 (ADR 0114).

## Decision

A view whose compressed batch plays a crop that leaves out at least an eighth of its record gains
(`CROP_LEFT_OUT_DIV`, `gains(raw_bytes_per_s, memsel, played)`), in addition to the two reasons of ADR 0110. The factor
is that of `k_for` with the floors of ADR 0114; Dots On and the other conditions of `allowed` still keep a view raw.
`acq.play_window = off` brings back the whole record and with it the raw read of these views.

## Alternatives

- The fork's rule: compress wherever the factor reaches the floor, the whole record played. It adds Auto depth Screen
  views and every crop-less slow view, where the whole record compressed lost in this tree's run; not taken without a
  measurement of them.
- Count any crop (#1044 as first written): at Auto depth Screen a delay of 2 div leaves a crop of 93 % of the record,
  a batch that plays almost the whole record compressed. The share of an eighth lies between that 7 % and the 22 % that
  gained at 10 us/div.
- Name the gate views (1 channel 100 us/div and 1 ms/div) only: a rule by time base, not by what the batch plays; the
  same cost model holds for 2 to 4 channels at the same record.

## Consequences

- At Auto depth Extended or a fixed 100 k depth these views now read pairs: CH1 alone at 100 us/div and 1 or 2
  channels at 200 us/div (k 15), 1 to 4 channels at 500 us/div, 1, 2, 5, 10 and 50 ms/div (k 12 or 15); at Auto depth
  Screen only with a delay of 3 div or more. Every view that compressed before keeps its factor (a host sweep of 66,420
  settings: none changed), and Dots On stays raw.
- `acq.play_window` now also decides the factor of these views; a crop `seq::crop_ok` refuses is no gain.
- A compressed batch keeps its costs (not armed ahead, the raw read of the newest frame every 200 ms). If a view
  loses, the way back is `acq.play_window = off` or a larger share; the views of 2 to 4 channels and of 2 ms/div and
  slower are assumed to follow the gate views, not measured.

## Verification

How each fact is known (ADR 0015):

- **Verified on the unit:** the crop's gain at 1 channel 10 us/div (ADR 0113, DHO924S and DHO804); the fork's records
  a second at 1 channel 100 us/div and 1 ms/div against this tree's raw ones (DHO924S, 2026-12-10). Before #1022, with
  the played window opted in, the same rule without the share gave +4 % at 1 channel 100 us/div and -4 % at 1 ms/div
  (DHO924S, #1044's head).
- **Not yet verified on hardware:** this rule with the locked cadence, every view it changes, a second unit. The gate
  views 1ch-100us, 1ch-1ms and 4ch-1ms against the fork's v0.2.2 and against `acq.play_window = off` are the check.

## References

- [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md),
  [ADR 0110](0110-live-compression-is-on-by-default-where-the-policy-gains-from-it.md),
  [ADR 0113](0113-the-played-window-of-the-live-compression-is-on-by-default.md),
  [ADR 0114](0114-the-live-compression-floor-is-3-for-short-records.md)
- `ui/src/board/policy/compress.rs` (`gains`, `CROP_LEFT_OUT_DIV`), `ui/src/board/dho/hw/settings.rs`
  (`live_compress`, `live_crop`), [docs/fork/compress.md](../../fork/compress.md) ("A played crop gains")
- Pull request #1044 (closed for this one)
