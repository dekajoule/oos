# ADR 0003: The GPU draws from commands in a helper process; the CPU stays the fallback

- Status: accepted
- Date: 2026-11-12
- Category: code

## Context

The software renderer kept one core busy at about half its time for the frame loop (53 % with four channels in Run,
DHO924S, 2026-11-12), and a monitor in HDMI Layout meant drawing the screen a second time on the CPU. The RK3399 has a
Mali-T860 that was idle. `oos-ui` is one static musl binary; Mesa needs glibc.

## Decision

With System > Graphics = GPU (the default) the CPU only records what is to be drawn, as a list of commands in two
layers (under and over the traces), and leaves the traces as phosphor maps. A separate process, `oos-gpu`, draws the
layers from the commands on the GPU, adds the traces and scales the picture for a monitor. The two share one memory
arena and a socket with a few fixed C structs. Every failure ends the helper, and `oos-ui` draws on the CPU again.

The CPU renderer stays complete. A recorded layer, replayed, gives exactly the pixels of drawing directly; a test holds
that for every kind of screen.

## Alternatives

- Layers as pixels, drawn on the CPU and uploaded every frame (the first version): frame loop 44 % of its core against
  35 % with commands.
- Linking Mesa into `oos-ui`: would end the static musl binary and tie the scope screen to the GPU stack's failures.

## Consequences

- Frame loop 53 % -> 35 % of its core, the helper 8.5 % (same measurement); the monitor's picture costs no CPU work.
- The GPU is no faster than the CPU at the traces. What it draws is paid by area: a command that covers pixels a later
  one covers again costs twice. Buttons and dialog frames therefore draw their border only where the fill leaves it
  (`Canvas::framed`, 2026-11-15: monitor GPU time 38.5 -> 12.3 ms with the measurement page open in HDMI Layout).
- Every new drawing primitive needs its command, its shader case in `oos-gpu.c` and the replay test.
- `tools/device-test.py` `frame_rate_by_graphics_and_monitor` holds the frame rate and the GPU time on the unit.

## Amendment 2026-12-16 (proposed): a failed helper is restarted a few times

Not implemented. Until this amendment is accepted and implemented, the decision above holds as built: a helper that
fails is ended, and the CPU draws until System > Graphics is changed.

### Why

One failed frame or one exit of the helper leaves the CPU drawing for the rest of the run, at the higher load given
under Context. Ending a failed helper also waits in the frame loop until the process is reaped (`Drop for Gpu`,
`ui/src/gpu.rs`), and that wait has no bound.

### Recovery

The frame loop owns it; no other thread starts, ends or reaps a helper.

1. A failure is a failed hello, frame or handover, or the helper's exit. The exit is an event: an event descriptor
   (`eventfd`) of the helper is in the set the frame loop already waits on, so an exit is seen with no frame in work.
   The helper's waiter signals it (below).
2. On a failure the loop cancels the pending panel captures, kills the helper and goes on. It does not wait.
3. The CPU draws the panel and the monitor from the next step, and remote commands and inputs are served as before.
4. When the event descriptor reports the exit, the loop reaps the helper and releases what was held for it.
5. A new helper starts only after that reap, and not before the backoff has passed. The backoff is a deadline that
   the loop compares with its clock once a step.
6. The start stays as it is: the CPU draws until the helper answers. The handover of the scan-out buffers that
   follows is part of the start: the loop sends a target and takes its answer when the socket has it. A restart adds
   no wait to the frame loop.

No signal handler and no periodic `waitpid` is used.

### The exit event

No helper exists without its exit event: what the event needs is made before the helper. A start makes the event
descriptor and the helper's waiter, a thread that waits for the process number, and only then spawns the process. When
one of the two cannot be made, no process is started and the start has failed. Handing the number to the waiting thread
cannot fail for lack of a resource. When the spawn fails, the waiter ends.

The waiter blocks in `waitid` with `WEXITED | WNOWAIT`, which reports the exit and leaves the process to be reaped. It
then signals the event descriptor and ends. It neither reaps nor touches what the frame loop holds. Because only the
loop reaps, and only after the signal, the process number is not reused while the waiter names it.

Once the process exists, every failure ends it through steps 2 to 4, a failed hello included.

### Bound

Three restarts, after 1 s, 5 s and 25 s, each counted from the failure before it. A restart whose start fails counts as
one. When the third restarted helper fails, at its start or later, no further helper is started: the CPU draws, and the
screen says that the GPU failed, as it does at each earlier failure. Changing System > Graphics starts the count again,
as does a new start of `oos-ui`.

Only a helper that had run is restarted. When the first start fails (no render node, no helper in the image, another
protocol version) the CPU draws until the setting changes, as today.

A setting change to CPU ends a running, starting or dying helper the same way and drops a restart that is waiting.
Back on GPU, the new helper starts only once the old one is reaped. The end of `oos-ui` keeps its own bounded close
(`Gpu::stopping`).

### Memory and buffers across a restart

- **At most one helper is not yet reaped.** The count of started and reaped helpers that releases scan-out buffers
  (`ui/src/scanout.rs`, `HELPERS`) depends on it.
- **Arena and tickets** belong to one helper. A new helper gets a new shared memory object and a new mapping, with an
  empty glyph atlas and no remembered blocks, so every first upload is whole. The old arena is never handed to
  another helper. Its tickets are dropped with the failure and are never collected from the new one.
- **Scan-out buffers** are the display's and outlive the helper. A buffer the failed helper was filling stays charged,
  and is neither shown nor written by the CPU, until that helper is reaped. Buffers already shown or queued for a flip
  are not affected. Until the reap the CPU presents into the free buffers; with none free, the screen holds its
  picture. A monitor is not closed while the helper still holds one of its buffers.
- That a reaped helper's GPU jobs write no buffer any more is assumed (the kernel ends them when the render node is
  closed); not yet verified on hardware.

A helper that never exits (stuck in the kernel) is never reaped: it is not restarted, its buffers stay charged, and the
CPU goes on drawing.

### Alternatives

- Restart without limit: a fault that recurs would repeat the failure, its wait and its message for as long as the
  scope runs.
- Start the count again after a stretch without a failure: recovers on a long run, but no longer bounds the number of
  restarts.
- A process descriptor (`pidfd`) opened after the spawn: opening it can fail, for example with no descriptor free,
  and leaves a process whose exit nothing reports. Getting it from the spawn itself takes an own `fork` and `exec`, with
  `unsafe` code, in a process with many threads.
- Start the new helper beside the dying one: needs memory for two arenas and a release rule per helper for the
  buffers.

### Consequences

- The wait for a frame's answer (up to 1.5 s in `Gpu::collect`) is how a hung helper is found and is not changed
  here. A helper that hangs again after each restart costs that wait at most four times.
- The tests drive the recovery with a stand-in helper and an injected clock: exit without a frame in work, exit with
  one, an exit event that cannot be made (no process is started), a failed hello after the spawn (the helper is
  reaped on its event), a failed restart, the third failure, a setting change while a helper is dying, and no reuse
  of a buffer before the reap.
- Showing the count or the state of the helper over SCPI is left to a later change, as experimental commands
  (ADR 0055). None is defined or implemented by this amendment.

## References

[gpu/README.md](../../../gpu/README.md), `ui/src/gpu.rs`, `ui/src/gfx.rs` (`Cmd`, `Rec::replay`), `gpu/oos-gpu.c`.
