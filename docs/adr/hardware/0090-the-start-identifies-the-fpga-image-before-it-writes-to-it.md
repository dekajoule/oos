# ADR 0090: The start identifies the FPGA image before it writes to it, and falls back to the stock image once

- Status: accepted (2026-12-01, by the maintainer)
- Date: 2026-11-29
- Category: hardware

## Context

OOS boots the stock FPGA image from slot 0x400000 and assumes that image from then on. The PLL and front-end lines are
set up while the FPGA loads, before OOS has read a register of the image (`cold-boot.md`, section 1.1). This is right
for one image. It is not right once a unit can carry an own image as well (`fpga-image.md`, section 6). An own image
may have other registers, and the stock writes could then put the image or the front end in a state that nothing
expects (assumed: nothing ties an own image to the stock register map; not yet verified on hardware).

Four things are needed before OOS starts any image other than the stock one:

- It must know which image it is talking to before it writes anything.
- A failed read must not look like an answer. An absent or half-up PCIe endpoint may read as all ones or as stale
  data (assumed: what a root complex usually returns for a read without a completion; not yet verified on hardware
  for this board). The board's register access has an infallible `rd` only.
- A unit whose own slot is empty, broken or holds an unknown image must still end up as a working oscilloscope.
- A selectable own slot must be explicitly allowed; its running image must be identified before backend writes.

The documented monitor offers `PROG` and `BOOT`, no flash read command. The RK3399 cannot read the FPGA flash, and
`BOOT` has no reply (`fpga-boot.md`). A pre-BOOT header or hash check is therefore not available. These are the
documented interface limits; no additional read mechanism is assumed.

The first point changes the order of the stock start. Every user runs that start. This is why the change gets a
record of its own before any code.

## Decision

The start reads the image's ID first, through a read that can fail. Apart from the boot monitor's `BOOT`, which
selects the slot, it writes nothing to the FPGA or its lines before the ID is known to be the stock image or a known
own image. An image booted from a selectable own slot that does not answer with a known own ID within a fixed start
bound leads to one boot of the stock slot and the stock backend. On the stock slot itself, an unknown ID stops the
start after the bounded `BOOT` retries.

Principles:

1. **ID first.** The board's register access gains a fallible read next to `rd`. The start reads the ID before it
   touches the PLL, the front-end lines or any register of the image. What an unknown ID leads to depends on the
   slot: after a boot of a slot other than the stock one it leads to the fallback of principle 3; on the stock slot
   it stops the start after the bounded `BOOT` retries, with a status line, and nothing is written.
2. **The stock start changes in order only.** Setting up the lines moves after the ID read. What the start ends with
   on the stock image stays the same. The pull request that implements this says "Behaviour: changed (order only)".
   Before that one is merged it is proven on a unit with the stock image, from a cold start and from a warm restart.
3. **One bounded fallback.** If an image booted from a slot other than the stock one does not answer with a known
   own ID within the start bound, OOS boots the stock slot once and runs the stock backend. It does not loop. The
   status line names what happened. The bound is a fixed value in the board family's data, not a value from the
   image list. It must also cover an image that is not on the list, which is the case the fallback is for. The
   fallback `BOOT` takes the path of every `BOOT` while the PCIe drivers are loaded: the BAR is dropped and the
   drivers are unloaded before it, and the link is brought up again after it. A `BOOT` behind a bound endpoint can
   lock the CPU up (`fpga-boot.md`; `up_with_boot_retries` does it this way).
4. **Allow the slot, identify the running image.** Before `BOOT`, the requested slot must be on the board family's
   selectable slot list. This permits an attempt, not a claim about the flash contents. After `BOOT`, a bounded,
   fallible PCIe read checks the running image's ID, version and capabilities against the known-image list before
   any backend writes. No flash header or hash is required: the preserved monitor cannot read one. An empty,
   broken or unknown own slot takes the fallback of principle 3 if the monitor remains responsive.
5. **The list lives in OOS.** Known own IDs, versions and compatible capabilities are data of the board family,
   next to its selectable slots. A new entry is a reviewed pull request in OOS. This compatibility check is not
   cryptographic verification of the flash contents.
6. **Slot and backend.** The setting is checked against the family's selectable slot list. For DHO, 0x400000 is
   the stock slot; 0x000000 is the golden/recovery slot, never an own image. This decision excludes 0x000000 from
   selectable slots and automatic fallback targets; implementation must narrow the existing `FPGA_SLOTS` list
   accordingly. Observing the golden image after a lost `BOOT` does not authorize backend writes: the bounded
   stock-BOOT retry path in `fpga-boot.md` still applies. The backend is chosen by the running image's answer,
   never by the selected slot. OOS sends only `BOOT` and writes nothing to the FPGA flash (ADR 0009).

Invariants:

- No write but the boot monitor's `BOOT` reaches the FPGA or its lines before the image's ID is known.
- No `BOOT` is sent while the PCIe endpoint is bound.
- A failed read is an error, never a value.
- With the stock image, the state after the start equals the state before this change: the comparison of the
  register sequences, and the unit's start trace.
- Only slots on the family's selectable list receive `BOOT`; DHO slot 0x000000 is excluded and never enters the
  own-image list. Rejection happens before sending a command.
- An allowed own slot may be booted without knowing its contents. A missing, failed or unknown running-image ID
  never authorizes backend writes and leads to one bounded stock fallback, as long as the running monitor still
  takes `BOOT` (`fpga-image.md`, section 2). A hang before the monitor runs is outside this guarantee.
- An unknown ID on the stock slot stops the start with no backend writes, after the bounded stock-BOOT retries.
- Host tests of the implementation cover rejected slots (including zero), failed reads, unknown IDs, successful
  identification and fallback exhaustion; traces assert no backend write before identification and no bound-PCIe BOOT.

## Alternatives

- **Choose the backend by the slot that was booted.** This is simpler, but a slot can hold a different image than
  expected, for example after a flash write by another tool. The image's own answer is the only reliable source.
- **Keep the stock order and read the ID afterwards.** This leaves the stock path untouched. But the stock writes
  then reach an own image before OOS knows what it is, which is the failure this record exists to prevent.
- **Take the start bound from the image list.** This gives a tighter bound per image. It does not cover an image that
  is not on the list.
- **Keep the list of known images with the image sources.** OOS would then depend on a tree outside it. The list
  belongs to what OOS is willing to boot, so it is OOS's data.

## Consequences

- The stock start of every unit changes in order. That is a risk to the one path all users run. The unit test on the
  stock image, cold and warm, is the gate.
- Narrowing `FPGA_SLOTS` also removes slot 0x000000 from `oos-fpgad fpga-boot --slot` and
  `cold-boot --power-on --slot`. The implementation changes both command paths and replaces the planned
  "fall back to slot 0x000000 once" in `docs/protocols/fpga-boot.md` with the stock-slot fallback.
- The board's register access has two reads. New start code uses the fallible one until the image is identified.
- A unit with a broken own image starts more slowly, by the start bound, and then runs as a stock unit.
- The fallback is a `BOOT`, and `BOOT` is carried out by the boot monitor of the running image. An own image that hangs
  before its monitor runs cannot take it. Such a unit needs a reset that does not go through the monitor, or a power
  cycle. This record does not provide one; the step that builds the fallback says which reset it uses.
- Every new own image needs a compatible identity entry before OOS writes to it. An allowed slot can still contain
  something else; post-BOOT identification detects an incompatible answer, not the contents before boot.
- These start and fallback rules are not yet verified on hardware. Their implementation needs the host tests above
  and the stock cold/warm runs of principle 2; this accepted record changes no running code.
- Worth a second look if an image needs a write before it can answer its ID. Today none does.

## References

- ADR 0009: areas OOS never writes.
- ADR 0010: unverified hardware functions are opt in.
- ADR 0067: a board family is a module behind `Target` and `Board`.
- `docs/protocols/cold-boot.md`, section 1.1: the stock start order.
- `docs/protocols/fpga-boot.md`: bounded `BOOT` retries and the planned slot-zero fallback.
- `hal/src/dho/boot/io.rs`: `up_with_boot_retries` and the command paths that check `FPGA_SLOTS`.
- `docs/protocols/fpga-image.md`, section 2: the running monitor and `BOOT`; section 6: own FPGA images.
- `hal/src/dho/boot/regs.rs`: `FPGA_SLOTS`, the allowed slots of the DHO family.
