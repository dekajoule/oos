# ADR 0090: The start identifies the FPGA image before it writes to it, and falls back to the stock image once

- Status: proposed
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
- A slot that is not the stock one must only be booted if it holds an image OOS knows.

The first point changes the order of the stock start. Every user runs that start. This is why the change gets a
record of its own before any code.

## Decision

The start reads the image's ID first, through a read that can fail. Apart from the boot monitor's `BOOT`, which
selects the slot, it writes nothing to the FPGA or its lines before the ID is known to be the stock image or a known
own image. An image booted from another slot that does not answer with a known own ID within a fixed start bound
leads to one boot of the stock slot and the stock backend. On the stock slot itself, an unknown ID stops the start.

Principles:

1. **ID first.** The board's register access gains a fallible read next to `rd`. The start reads the ID before it
   touches the PLL, the front-end lines or any register of the image. What an unknown ID leads to depends on the
   slot: after a boot of a slot other than the stock one it leads to the fallback of principle 3; on the stock slot
   it stops the start with a status line, and nothing is written.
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
4. **Only known images are booted from a slot other than the stock one.** Before a `BOOT` to such a slot, the slot's
   header is checked against the list of known own images: name, version, hash. A slot whose header is not on the
   list, or cannot be read, is reported and not booted. How the header is read is left open for the step that
   builds it. It must be a read only: no `PROG`, no flash write, nothing that changes the slot.
5. **The list lives in OOS.** The known own images are data of the board family, next to its list of allowed slots.
   A new entry is a reviewed pull request in OOS.
6. **Slot and backend.** The slot OOS boots is a setting checked against the family's slot list. The backend is chosen by
   what the image answers (ID, version, capabilities), never by the slot. OOS sends only `BOOT` and writes nothing to
   the FPGA flash (ADR 0009).

Invariants:

- No write but the boot monitor's `BOOT` reaches the FPGA or its lines before the image's ID is known.
- No `BOOT` is sent while the PCIe endpoint is bound.
- A failed read is an error, never a value.
- With the stock image, the state after the start equals the state before this change: the comparison of the
  register sequences, and the unit's start trace.
- A slot that is empty, cannot be read or holds an image not on the list is never booted; the unit stays on the
  stock image (principle 4).
- A listed image that does not answer with its ID within the start bound leads to the stock image and the stock
  backend, as long as that image's boot monitor still takes a `BOOT` (`fpga-image.md`, section 2). An image that hangs
  before its monitor runs is outside this guarantee (see Consequences). An unknown ID on the stock slot stops the
  start with nothing written.
- OOS never boots a slot it cannot identify.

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
- The board's register access has two reads. New start code uses the fallible one until the image is identified.
- A unit with a broken own image starts more slowly, by the start bound, and then runs as a stock unit.
- The fallback is a `BOOT`, and `BOOT` is carried out by the boot monitor of the running image. An own image that hangs
  before its monitor runs cannot take it. Such a unit needs a reset that does not go through the monitor, or a power
  cycle. This record does not provide one; the step that builds the fallback says which reset it uses.
- Every new own image needs an entry in the family's list before OOS boots it from another slot.
- Worth a second look if an image needs a write before it can answer its ID. Today none does.

## References

- ADR 0009: areas OOS never writes.
- ADR 0010: unverified hardware functions are opt in.
- ADR 0067: a board family is a module behind `Target` and `Board`.
- `docs/protocols/cold-boot.md`, section 1.1: the stock start order.
- `docs/protocols/fpga-image.md`, section 6: own FPGA images.
- `hal/src/dho/boot/regs.rs`: `FPGA_SLOTS`, the allowed slots of the DHO family.
