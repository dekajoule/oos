# ADR 0124: A failed GPU helper is restarted up to three times, and the frame loop never waits for its end

- Status: proposed
- Date: 2026-12-16
- Category: code

Amends ADR 0003 (every failure ends the helper, and the CPU draws until System > Graphics is changed). Proposed: the
pull request stays open at least 72 hours for discussion (ADR 0031). Not implemented; until it is, ADR 0003 holds as
built. On its acceptance the status of ADR 0003 becomes "accepted, amended by ADR 0124".

## Context

With System > Graphics = GPU, one failed frame or collect, or one exit of `oos-gpu`, sets `gpu_failed`
(`ui/src/main.rs`: `gpu_frame` for a frame it sends or collects, `show_finished_frame` for the collect of a frame sent
in an earlier step), and the CPU draws until System > Graphics is changed, at the load ADR 0003 gives.

Two waits in the frame loop have no useful bound:

- Ending a helper waits until the process is reaped (`Drop for Gpu`, `ui/src/gpu.rs`: `kill()`, then a blocking
  `child.wait()`). This also happens when the setting changes to CPU and when a start fails.
- Handing over the scan-out buffers blocks: `target_dmabuf` waits up to 2 s for each buffer, for the panel's buffers
  at the start (`gpu_targets`) and for a monitor's buffers at its first GPU frame (`hdmi_targets`). A helper that
  answers no handover can hold the frame loop for several seconds.

The wait for a frame's answer (up to 1.5 s, `Gpu::collect`) is how a hung helper is found; the close at the end of
`oos-ui` is bounded already (`Gpu::stopping`).

## Decision

A helper that had run and then fails is killed without waiting, and the CPU draws from the next step; the frame loop
reaps it when its exit event fires and starts a new one after a back-off, at most three times, after 1 s, 5 s and
25 s. The frame loop alone starts, ends and reaps helpers; no signal handler and no periodic `waitpid` is used.

### Recovery

1. A failure is a failed hello, a failure of the panel's handover, a failed frame, or the helper's exit. A refused
   handover message for a monitor's buffer is none: as today, only the monitor's picture goes to the CPU
   (`hdmi_targets`); but a failed export of one of the monitor's buffers (`h.export(i)?`, before the message to the
   helper) fails the GPU frame, as today, and is a failure. The exit is an event: an event descriptor (`eventfd`) of
   the helper is in the set the frame loop already waits on (`Device::inputs`), so an exit is seen with no frame in
   work.
2. On a failure the loop cancels the pending panel captures, kills the helper, lowers the GPU clock floor
   (`clockfloor::gpu_helper(false)`, at the kill, since the CPU draws from then on) and goes on. It does not wait.
3. The CPU draws the panel and the monitor from the next step; remote commands and inputs are served as before.
4. In the step the event descriptor reports the exit, the loop reaps the helper, closes the descriptor and releases
   what was held for it, the scan-out buffers as built (Memory and buffers across a restart). A reported exit
   therefore never ends a later wait again, and the loop does not spin.
5. A new helper starts only after that reap, and not before the back-off has passed. The back-off is a deadline the
   loop compares with its clock once a step.
6. The start and the handover stay as built: the CPU draws until the helper answers its hello, and the handover then
   blocks as described under Context. A restart therefore adds the wait of one start: nothing when the new helper
   answers, at most 2 s per buffer handed over when it does not. Making the handover non-blocking is left to a later
   change.

A helper **had run** when its start was complete: the hello answered and the panel's buffers handed over. A helper
that answered its hello but failed the panel's handover is a failed first start.

### The exit event

No helper exists without its exit event. A start makes the event descriptor and the helper's waiter, a thread that
waits for the process number, and only then spawns the process. When one of the two cannot be made, no process is
started and the start has failed. Handing the number to the waiter cannot fail for lack of a resource. The waiter
first blocks on that handoff and calls `waitid` only once it has received the number of a process the spawn returned,
so it never asks for a process that does not exist yet. When the spawn fails, the loop drops its side of the handoff:
the waiter receives no number and ends without calling `waitid`, the loop closes the event descriptor, and nothing goes
into the close's pending list. Nothing is left to reap either: when `exec` fails, Rust's `Command::spawn` reaps the
child itself before it returns `Err`, before any number is handed over, so the rule that only the loop reaps holds for
every number the waiter receives. The start has then failed like any other (Bound): a first start leaves the CPU
drawing until the setting changes, a restart counts as one of the three, with the message given there.

The waiter blocks in `waitid` with `WEXITED | WNOWAIT`, which reports the exit and leaves the process to be reaped. It
then signals the event descriptor and ends. The waiter holds its own reference to the event descriptor, so the
descriptor stays open until the waiter has written to it, even when the loop has closed its side, as the close at the
end of `oos-ui` does; a write never goes to a closed descriptor or to a number reused since. It neither reaps nor
touches what the frame loop holds. Because only the loop reaps, and only after the signal, the process number is not
reused while the waiter names it. The one exception is the close at the end of `oos-ui`, which reaps through `try_wait`
(`Gpu::stopping`) without waiting for the signal: a waiter's `waitid` on the reaped process then returns `ECHILD`, and
no helper is spawned during the close.

Once the process exists, every failure ends it through steps 2 to 4, a failed hello included.

### Bound

Three restarts, after 1 s, 5 s and 25 s, each counted from the failure before it. A restart whose start fails counts
as one. When the third restarted helper fails, at its start or later, no further helper is started and the CPU draws.
Changing System > Graphics starts the count again, as does a new start of `oos-ui`.

Only a helper that had run is restarted. When the first start fails (no render node, no helper in the image, another
protocol version, a failure of the panel's handover) the CPU draws until the setting changes, as today.

A setting change to CPU ends a running, starting or dying helper the same way and drops a restart that is waiting.
Back on GPU, the new helper starts only once the old one is reaped.

The screen says what happened: "GPU failed: restarting" at a failure that is followed by a restart, and "GPU failed:
drawing on the CPU until Graphics is changed" at the last one. When a restart is due, or the setting is back on GPU,
and the old helper is still not reaped, it says once "GPU helper did not end: drawing on the CPU".

### The close at the end of `oos-ui`

At SIGTERM a helper that was killed but is not yet reaped goes into the close's pending list like a running one,
because the display is released only after every helper (`ui/system/src/shutdown.rs`). A restart that waits for its
back-off is dropped. The waiter thread is never joined and is not one of the workers the close waits for: for a helper
stuck in the kernel it never returns.

### Memory and buffers across a restart

- **At most one helper is not yet reaped.** The count of started and reaped helpers that releases scan-out buffers
  (`ui/src/scanout.rs`, `HELPERS`) depends on it.
- **Arena and tickets** belong to one helper. A new helper gets a new shared memory object and a new mapping, with an
  empty glyph atlas and no remembered blocks, so every first upload is whole (`Gpu::spawn` already does this). The old
  arena is never handed to another helper. Its tickets are dropped with the failure and never collected from the new
  one.
- **Scan-out buffers** are the display's and outlive the helper. A buffer the failed helper was filling stays charged,
  and is neither shown nor written by the CPU, until that helper is reaped. Buffers already shown or queued for a flip
  are not affected. Until the reap the CPU presents into the free buffers; with none free, the screen holds its
  picture. A monitor is not closed while the helper still holds one of its buffers.
- **The release at the reap stays as built** (#932, ADR 0003). Today `Drop for Gpu` kills the helper, waits for it
  (`child.wait()`) and counts it reaped (`HELPERS.reap()`); the next `retire` (`ui/src/drm.rs`, before every charge
  and every step) calls `Scanout::reaped` and frees the buffer the helper was filling. With this record the loop's reap
  on the exit event counts the helper reaped instead. A reap says only that the process was collected: that its GPU
  jobs write no buffer any more is assumed (the kernel ends them when the render node is closed), as the doc of
  `Helpers` (`ui/src/scanout.rs`) says, not yet verified on hardware. Today it applies once until System > Graphics is
  changed; with the restarts it applies up to four times per run of `oos-ui` with no change of the setting. The run on
  a unit under Consequences is therefore a condition for merging the implementation of the restarts, not for
  accepting this record. The author of this record confirms this buffer rule before the record is accepted.

A helper that never exits (stuck in the kernel) is never reaped: it is not restarted, its buffers stay charged, and the
CPU goes on drawing.

## Alternatives

- Restart without limit: a fault that recurs would repeat the failure, its wait and its message for as long as the
  scope runs.
- Start the count again after a stretch without a failure: recovers on a long run, but no longer bounds the number of
  restarts.
- A process descriptor (`pidfd`) opened after the spawn: opening it can fail, for example with no descriptor free,
  and leaves a process whose exit nothing reports. Getting it from the spawn itself takes an own `fork` and `exec`,
  with `unsafe` code, in a process with many threads.
- Start the new helper beside the dying one: needs memory for two arenas and a release rule per helper for the
  buffers.
- Release a failed helper's buffer only after the reap and once its dma-buf is idle: a non-blocking `poll` on the
  buffer's dma-buf (`Display::export`) for write fences, or `DMA_BUF_IOCTL_EXPORT_SYNC_FILE` (kernel 6.12), tells
  whether a GPU job still writes it. It removes the assumption instead of testing it, but depends on the GPU driver
  attaching its job fences to imported buffers, which is not verified on hardware either. It is the fallback if the
  run on a unit fails.

## Consequences

- Ending a helper no longer waits in the frame loop. The waits of a start and of a frame's answer stay: a helper that
  hangs again after each restart costs them at most four times.
- The setting can also be changed remotely (`:SYSTem:GRAPhics`). A script that toggles it starts the count again each
  time; that is accepted, because it is an explicit change.
- `:SYSTem:STATe?` already shows whether the GPU really draws (its `gpu` part appears only then), so a recovery is
  visible remotely without a new command. Showing the count or the state of the helper over SCPI is left to a later
  change, as experimental commands (ADR 0055); none is defined here.
- The tests drive the recovery with a stand-in helper and an injected clock: exit without a frame in work, exit with
  one, an exit event that cannot be made (no process is started), a failed hello after the spawn (the helper is
  reaped on its event), a failed restart, the third failure, a setting change while a helper is dying, the close while
  a helper is dying, and no reuse of a buffer before the reap.
- The implementation of the restarts is not merged before a run on a unit has passed. It needs what does not exist
  yet: a test hook, not part of a release build (for example an environment variable of `oos-ui` that
  `tools/device-test.py` sets), that kills `oos-gpu` with SIGKILL while a frame is in work, names the buffer the killed
  helper was filling, and has the CPU write a known pattern into it as soon as the exit event fires. With Graphics =
  GPU, a monitor attached and the heaviest known frame (HDMI Layout with the measurement page open), it makes a number
  of kills set before the run, counting only kills with a frame not yet collected. Each passes when the pattern reads
  back unchanged after a wait longer than the GPU driver's job timeout (not the 1.5 s of `Gpu::collect`, which says
  nothing about the kernel); a changed pattern is a late write, that is a torn or stale picture. If the run fails, the
  release waits for an idle buffer (Alternatives), or the restarts are left out.

## References

[ADR 0003](0003-gpu-drawing-in-a-helper-process.md), `ui/src/gpu.rs` (`Gpu::spawn`, `target_dmabuf`, `Gpu::collect`,
`Gpu::stopping`, `Drop for Gpu`), `ui/src/main.rs` (`gpu_follow`, `gpu_frame`, `show_finished_frame`, `gpu_targets`,
`hdmi_targets`, the close), `ui/src/drm.rs` (`retire`, `Display::export`), `ui/src/scanout.rs`,
`ui/system/src/shutdown.rs`, `gpu/oos-gpu.c`.
