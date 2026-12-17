# ADR 0010: A hardware function that is not verified on a unit is off by default

- Status: accepted
- Date: 2026-11-13
- Category: hardware

## Context

Much of what OOS knows about the FPGA was worked out and tested on the host, and the forks bring functions that ran on
one model only (a DHO804, a DHO924S). A function that uses an FPGA block in a new way can be right on the host and
wrong on a unit. Example (DHO924S, 2026-11-15): the auto set-up took its signal levels from the FPGA's measurement
unit and got the levels of an earlier signal back for every request, so Auto chose a wrong scale.

## Decision

A function that drives the hardware in a way not yet verified on a unit is merged switched off. It is switched on by a
key in `/oos/system.conf` (or an environment variable for a test), and becomes the default only after it was seen
working on a unit; the document of the function says which unit and when.

Keys of this kind at the time of writing: `autoset.levels = unit`, `acq.prearm = on`, `acq.pipeline = batch` (ADR 0004).

The keys on 2026-11-15, as read by the code (`crate::sysconf::flag` and `setting_of`, until 2026-11-16
`crate::drawpipe::conf_value`; the list above had missed four):

| Key | Function | State |
|---|---|---|
| `acq.pipeline = frames` | the Standard draw path, the way back (ADR 0029) | Batch on by default since it was verified on the unit 2026-11-16 (until then `acq.pipeline = batch`, off by default) |
| `acq.prearm = off` | no arming of the next batch before the current one is decoded | arming ahead on by default since it was verified on the unit 2026-11-27 (the whole device test with it on, no failed disarm; until then `acq.prearm = on`, off by default) |
| `acq.compress = on` | min/max pairs from the FPGA instead of every sample, 1 us/div and slower | off by default |
| `acq.play_window = on` | a compressed batch plays only the screen and its margins around the trigger point (`docs/protocols/record-play.md` 3.4) | off by default; not yet verified on hardware (added 2026-12-08) |
| `acq.read_lead = on` | the read-out of a long batch starts after frames 0 and 1, which are left out unseen anyway (`docs/protocols/acquisition-start.md`, "Frames 0 and 1 of a batch") | off by default; a play of several frames from a frame other than 0 in a live batch is not yet verified on hardware (added 2026-12-10) |
| `acq.flow = off` | where the lock is on and the read bounds a batch (not the workers' grant, not its plan), batches read back to back, each armed right after the read before (the live compression's too), aimed at the step their own read makes (ADR 0121); off: the held fill of ADR 0115 | on by default since it was verified on the unit 2026-12-11 (ADR 0122; added 2026-12-11, off by default) |
| `acq.frame0 = drop` | the way back from the default: frames 0 and 1 of every long batch left out unseen, also once the settings stand, where by default they are checked in batches of up to 128 frames (`acq.frame0 = steady`: in every batch; `docs/protocols/acquisition-start.md`, "Frames 0 and 1 of a batch") | the checks once the settings stand are on by default since they were verified on the unit 2026-12-10 (ADR 0118; added 2026-12-10 as `acq.frame0 = steady`, off by default) |
| `acq.interp = fast` | the fast interpolation of sparse frames | off by default |
| `perf.place = on` | the threads and the DMA interrupts on fixed cores | off by default |
| `analysis.background = on` | the live spectrum and the live power rows measured on a background thread | off by default (the power rows added 2026-12-10) |
| `perf.fifo = off` | the acquisition thread at normal priority instead of `SCHED_FIFO` 1 | on by default since it was verified on the unit 2026-11-25 (one thread at FIFO, the hw thread) |
| `perf.clocks = off` | no A72 and GPU clock floors while the acquisition runs | on by default since it was verified on the unit 2026-11-25 (1416 MHz and 600 MHz in RUN, back at STOP, 39 °C) |
| `trig.serial_hw = on` | the UART protocol trigger in the FPGA's receiver | off by default |
| `autoset.levels = unit` | auto set-up levels from the FPGA's measurement unit | off by default; failed on the unit 2026-11-15; ignored since 2026-12-06 (every auto set-up uses the records, a stored `unit` is noted once in the log), removed after a same-input comparison on a unit |
| `adc.overclock = on` | System > Overclock: an ADC clock above 1.25 GHz from the next start | off by default; every step boots, but records at the full rate lose samples (unit 2026-11-16; added 2026-11-17) |
| `xdma.msi = on` | DMA completion by MSI instead of polling in a cold start of `oos-fpgad` (`docs/protocols/fpga-boot.md`) | off by default; verified on a DHO804 only, the DHO924S cold-start check is pending (added 2026-12-08) |
| `pacing.clock = timer` | the frame loop on its 30 Hz timer instead of every third vblank of the panel (`ui/src/pacing.rs`) | flip on by default since it was verified on the unit 2026-11-25 (panel 97.4 Hz, 32.5 pictures/s, no fallback); `timer` is the way back |
| `trig.hw_status = off` | trigger status read from the FPGA | on by default since it was verified on the unit 2026-11-13 |
| `meas.deep_raw = off` | mean-type measurements from raw deep reads | on by default since it was verified on the unit 2026-11-15 |
| `update.warm_restart = off` | after a kexec install, the install start waits for a power cycle instead of restarting into the new build's trial start | the restart on by default since it was verified on the unit 2026-12-15, on a DHO924S only (ADR 0123; until then `update.warm_restart = on`, off by default) |

A verified key keeps its `off` for a while as the way back; it is removed with the old path.

## Consequences

- The default behaviour of a release is what ran on a unit.
- Work from forks can be merged before it is verified everywhere, without changing what other owners get.
- Each such key is a second path that has to be kept working and tested; a key that was verified is made the default
  and removed, one that failed is removed with its code, so the list stays short.
- The documents keep the three words apart: verified on the unit, assumed, not yet verified on hardware (ADR 0015).

## References

[network.md](../../network.md) (`/oos/system.conf`), [fork/perf-plan.md](../../fork/perf-plan.md),
`ui/src/sysconf.rs`, `ui/src/ui/autoset.rs`.
