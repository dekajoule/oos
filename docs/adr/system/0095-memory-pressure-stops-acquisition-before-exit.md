# ADR 0095: High process memory (RSS) stops acquisition before a leak exit

- Status: proposed
- Date: 2026-11-30
- Category: system

## Context

The kernel OOM killer can end the UI without an acquisition STOP. Public workloads include float records of up to
125 M samples, so a process threshold must allow both old and replacement records. CPU memory is about 4 GB on the
DHO800 according to the teardown evidence in [the hardware reference](../../hardware/datasheets.md); suitability
of the containment thresholds on a DHO804 is not yet verified on hardware.

## Decision

The UI samples process memory (RSS) once a second. It warns above 1536 MiB, requests STOP above 2048 MiB and holds
RUN while RSS rises or awaits a stable sample. Two consecutive available, non-increasing samples at most two
seconds apart release the hold, even above 2048 MiB; RSS below 1536 MiB also releases it. Acquisition stays stopped
until an explicit RUN or Single. Retained records and histories can keep RSS high after STOP. An exit requires
RSS to keep strictly rising above the hard limit for a full five-second window. A plateau, fall, sample at or below
the hard limit, missing sample or polling gap longer than two seconds resets the window. Stable retained memory
never causes an exit.

Before a memory exit, the UI durably saves `/oos/memory-stop`. The next start applies this latch after restoring
settings and before acquisition, including the first record of an empty source. The latch survives process restarts
and reboots and is cleared by an accepted RUN or Single. File errors keep STOP in effect. The UI exits through normal cleanup
with `RECOVERY_EXIT_CODE` from `ui/system/src/memory.rs`; the ordinary supervisor restart loop is unchanged.
The full contract is in [memory.md](../../memory.md).

## Consequences

The policy is independent of leak fixes and cannot guarantee successful allocations or timely checks in a blocked
frame loop. Constants keep it separate from measurement settings until a system memory-policy settings group exists.
Injected-time tests cover the policy without hardware. Threshold budgets and limitations live in memory.md.
