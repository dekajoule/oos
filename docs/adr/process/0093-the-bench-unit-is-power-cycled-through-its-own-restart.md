# ADR 0093: The bench unit is power-cycled through its own Restart while it answers

- Status: proposed
- Date: 2026-11-29
- Category: process

## Context

ADR 0070 lets the agent run the boot class itself: install, power off and on, confirm, check. It does the power cut
through a switchable outlet (`tools/bench-power.sh`), which the bench does not have yet, so every cold start waits for
a person at the scope. The scope can cut its own power: OOS's Restart sends the front-panel MCU its restart frame
(`FA 05 03 3C AF`), and the MCU cuts the power and starts the scope again. On the unit this is a real power cut
(verified on the unit, DHO924S, 2026-11-29, five times: three through the dialog's Restart by hand through the web
page's `/cmd` on build 20261129-221558, then a trial start the same way and one by the tool on build
20261129-235438): the power LED turns red, the Zynq's loader starts from reset with the same reboot status as after
the power key, U-Boot starts from reset, and the trial start was confirmed by the start-up watcher
([board.md](../../protocols/board.md) 8.3).

## Decision

**While the scope answers over SSH, the bench unit is power-cycled through its own Restart: `tools/bench-power.sh`
with `OOS_POWER=mcu`, under the update lock of ADR 0070, sends what OOS's Restart sends (the card closed, the restart
frame). An outlet is needed only for a scope that does not answer.** This amends ADR 0070's "the bench unit is powered
through an outlet"; its rules for the cut (the update lock, no cut while an `oos-update` runs, a run on the unit per
pull request) stay.

- The tool waits until the start is done (`--until-started`: down, up with a new boot id, the start-up watcher
  ended), so the boot class is one command: `bench-power.sh cycle --until-started`.
- `mcu` does not switch off or on: an off could not be undone without a person or an outlet, and a scope that does
  not answer cannot be restarted by its MCU (`--force` does not apply).
- The frame and the steps before it are a second implementation of oos-ui's power path, kept in the tool so that every
  image with `flock` (ADR 0092) can be restarted from the bench computer, also when oos-ui hangs or has stopped,
  once it has set up the MCU's port in this boot (the port's speed is the one oos-ui sets; verified on the unit only
  with oos-ui running. Assumed, not yet verified on hardware: without it the MCU would not take the frame, and the
  tool fails without a cut); the frame is the `dho` family's, other boards are refused.
- The restart runs inside the session that holds the update lock, so the cut cannot fall outside it; the tool counts
  a dropped session as the cut only after the scope said the frame was written.

## Alternatives

- **Only the outlet** (ADR 0070 as it is): needs hardware at every bench, at mains voltage, for what the scope does by
  itself.
- **The power key and the dialog's Restart through the web page** (`/cmd`: `key 0x1b`, then a tap): no change to the
  tool's way in, but it depends on where the dialog lies on the screen and on oos-ui running; used by hand on
  2026-11-29 to find this out.
- **`oos-fpgad power restart`, the sequence in one function of `oos-hal` for both programs:** one implementation, but
  changes in `fpgad/` and `ui/`, and only images built after it could be restarted. It can follow.

## Consequences

- A cold start no longer needs a person or an outlet while the scope runs OOS and answers. A scope that hangs, does
  not answer, or runs the stock system still needs the power key or an outlet.
- The MCU cuts the power for less than about 2 s, not the 30 s wiki/Troubleshooting.md asks of a power cycle at the
  mains, where "Start-up stopped" after a quick restart is named. Five MCU restarts on the unit started cleanly (after
  the tool's, the start-up ended with `end`); `--until-started` reports an `abort` of the start-up and a failed or
  rolled-back trial with exit 3, so a short cut that does not start cleanly shows at once and is a reason to look at
  this decision again.
- `bench-power.sh` keeps the lock only as long as it runs (the scope's lock command waits on the session's input).

## References

`tools/bench-power.sh`, `tools/tests/test_bench_power.py`, [device-testing.md](../../device-testing.md) (Power at the
bench), [board.md](../../protocols/board.md) 8.3, [frontpanel.md](../../protocols/frontpanel.md), `ui/src/main.rs`
(`power`), ADR 0052, ADR 0070, ADR 0092.
