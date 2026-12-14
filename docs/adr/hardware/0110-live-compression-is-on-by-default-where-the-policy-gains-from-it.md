# ADR 0110: live compression is on by default where the policy says it gains

- Status: proposed
- Date: 2026-12-08
- Category: hardware

## Context

ADR 0010 merges a hardware function switched off until it was seen working on a unit. Live compression (min/max pairs
from the FPGA instead of every sample, key `acq.compress`) was off under that rule. It has now been verified on the
DHO924S (unit runs 2026-12-08): where the policy rule `policy::compress::gains` turns it on, the waveform rate rises by
12 to 77 %, at 1 ms/div with 1 M points by 53 %; nowhere else does it lose waveforms. The Dots AUTO default was checked,
and a saved Dots On stays On.

## Decision

Live compression is on by default wherever the policy rule `policy::compress::gains` turns it on: a raw read rate above
200 MB/s or a raw record above 100 k points. `acq.compress = off` in `/oos/system.conf` is the way back. Once accepted,
this record supersedes the opt-in clause of ADR 0010 for this function only; ADR 0010 stays as it is.

## Consequences

The `acq.compress` row of ADR 0010 reads "off by default" and is outdated for this function once this record is
accepted. Other functions of that table stay opt-in. A unit where the gain turns out to be a loss is a reason to
revisit the thresholds of the rule, or the default.

## References

- [ADR 0010](0010-unverified-hardware-functions-are-opt-in.md)
- `ui/src/board/policy/compress.rs`, [docs/fork/compress.md](../../fork/compress.md)
- PR #950
