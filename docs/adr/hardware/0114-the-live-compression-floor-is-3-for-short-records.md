# ADR 0114: the live compression starts at factor 3 for short records

- Status: proposed
- Date: 2026-12-10
- Category: hardware

## Context

ADR 0110 turned the live compression on by default where `policy::compress::gains` says it gains; the factor of a view
is `k`, and a view below the floor `k_min` is read raw. That floor was 12 (a run of 2026-12-07, free-running with the
whole record played, had lost 20 % at k 3), and 7 for records whose raw frames are large (`K_MIN_LARGE`). Since then the
played window (ADR 0113) and the locked cadence (#1022) are in, and the floor was measured again. The owner decided on
the night of 2026-12-09: "k_min = 3 is the default", for maximum speed.

ADR 0010 asks for evidence on a unit before a hardware function is on by default; this record says what the evidence
is and what is not covered.

## Decision

The floor for short raw frames is 3 (`K_MIN`); the floor for large raw frames (`LARGE_FRAME_BYTES`, 125 kB) stays 7
(`K_MIN_LARGE`). `acq.compress.k_min = N` and `acq.compress.k_min_large = M` in `/oos/system.conf` (or the variables
`OOS_COMPRESS_K_MIN` and `OOS_COMPRESS_K_MIN_LARGE`) set them, N and M from 2 to 16383. `acq.compress.k_min = 12` with
`acq.compress.k_min_large = 7` gives the old floors back and is the fallback if a view turns out to lose. A wrong value
is named on stderr when the program starts and ignored. ADR 0110 stays as it is; this record sets the floor it left
to the code.

## Alternatives

- Keep 12: reads 1 us/div and 2 us/div raw, and leaves the gain below. Rejected by the owner's decision.
- The fork's 2: measured faster at 1 ch 1 us/div (8,503 records/s), but a point then stands for 2 samples only; not
  taken without a measurement of the other views.

## Consequences

- Records of k 3 to 11 now compress: 1 channel at about 1 us/div, and where the record is short, other views the
  policy rule lets through. Dots On stays raw at every floor (`allowed`).
- The decision rests on a few views. What follows from it for the others is assumed, not measured: a change of the
  floor to 3 moves only views with k from 3 to 11, and the fixed costs of a compressed batch (no pre-arm, the raw
  re-read every 200 ms) are paid there too. A view that loses is a reason to raise the floor, or to make it depend on
  the view.
- A large frame at k 3 to 6 (4 channels at 5 us/div) stays raw as before; k 3 on a large frame is not measured.

## Verification

How each fact is known (ADR 0015):

- **Verified on the unit** (a DHO924S, 2026-12-09, a RAM build of main with #1022, `acq.play_window` on, Display
  Auto, records used a second): 1 channel, 1 us/div: k 1 6,706, k 3 7,957 (+19 %); main 6,763; the fork about 8,503.
  A combined run: 4 channels, 1 us/div, Display Auto +7.4 %; 1 channel, 1 ms/div unchanged (+-0). Dots On raw: 5,739
  (main 5,923), unchanged by the floor. One unit, one run each.
- **Not measured, assumed, not yet verified on hardware:** 1 channel and 2 channels at 2 us/div (k 6), the fine
  time base (k 3 to 11 at 3.8 us/div), `acq.play_window = off` with k 3, 4 channels other than at 1 us/div, a second
  unit (DHO804), long runs. The default for these views is the owner's decision, not a measurement; the way back is
  `acq.compress.k_min = 12`.

## References

- [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md), [ADR 0110](0110-live-compression-is-on-by-default-where-the-policy-gains-from-it.md),
  [ADR 0113](0113-the-played-window-of-the-live-compression-is-on-by-default.md)
- `ui/src/board/policy/compress.rs`, [docs/fork/compress.md](../../fork/compress.md)
- Pull request #1068
