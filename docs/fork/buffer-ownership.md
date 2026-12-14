# Stock FPGA batch route: buffer ownership

This is a description of the running host pipeline, not a proposed zero-copy interface. Scope: normal live
acquisition through the hardware batch path, including compressed reads, the newest-record tap, the native
and decoded drawing adapters and the local CPU/GPU display. Roll, scan, segmented recording and remote
presentation are outside this route. See the [architecture](../architecture.md) and the
[batch ownership contract](../adr/code/0098-every-draw-adapter-shares-one-batch-contract.md).

## Units and evidence

All formulas and software limits below are **derived** from the named implementations, not measured memory
usage. Array sizes describe payloads; allocator capacity, metadata, alignment and driver allocations can add
to them. A count of ledger charges is not a byte budget. Actual allocation peaks and transfer, record and
picture rates on a unit at this revision are **not yet verified on hardware**.

Let B be records returned in a batch, R the lane ratio in the applied acquisition parameters, N the returned
window length (compressed length for min/max play), H the header length (16 in header mode, otherwise zero).
Let S be the wire stride, P the sum of the lengths of the decoded channel vectors, W and L the width and
height of the main trace plane, and Z and T those of the zoom plane (both one when disabled). There are four
channel planes, even if fewer channels are enabled. These are software dimensions, not instrument settings.

The HAL's ordinary frame length is 2RN + H and S = 8 ceil((2RN + H)/8). Minimum raw play can use a larger
stride; use the HAL's actual read length, not a calculation from the visible window.
[frame.rs](../../hal/src/dho/seq/frame.rs) records the eight-byte padding as verified on a unit on
2026-11-04; this document makes no new hardware observation.

## Flow and ownership

| Buffer / owner | Derived payload and lifetime | Full policy |
|---|---|---|
| Transport: acquisition thread's `BatchRun::dma` | B S valid bytes; `DmaBuf` allocates 4096 ceil(maximum requested bytes / 4096) + 8192 bytes when grown. Reused after read failure or until swapped for a free buffer. | Reserve before arm; return unused reservations on failure. The batch pool has three buffers including the one being read; no new lending when all are busy. |
| Transport: `BatchRun::raw_dma` | Same allocation rule, sized to the optional raw newest-record or screen-window reread rather than the whole batch. Valid until consumed by decoding or next read. | One synchronous scratch buffer, not a queue; optional rereads are scheduled separately. |
| Samples: `Batch::lease` / claimers | The entire lent DMA allocation, not just the claimed range. Frame claims are disjoint slices; immutable until the last drawing reference drops. The buffer returns to the acquisition pool even if batch metadata remains queued. | No loan without a replacement buffer. Admission can decline; if the completed read cannot be lent, the non-newest share is excluded and the newest record may be drawn by the screen. |
| Retained: hardware shared queue / newest tap | A decoded `Frame` owns 4P bytes of float samples, plus optional auxiliary data. The shared latest frame is a separate clone; the queue's entries transfer to the frame loop or are dropped. A raw second read can supply the newest record. | Drop oldest until at most 256 frames and 32 Mi samples remain, except the newest stays regardless of size. This is a logical sample count, not a bound on RSS. Drawn newest records do not earn a second drawing credit. |
| Draw worker: decoded scratch | 4P bytes per decoded frame, per drawer; vectors can be reused to their high-water capacity. Native codes access the lent bytes instead. Scratch is private to the drawer and may be overwritten on the next claim. | No separate queue; bounded by drawer concurrency. |
| Contribution: batch bands | For each allocated channel, 2WL bytes and, if enabled, 2ZT zoom bytes, partitioned into bands of at most 243 columns. Retained spare bands can have previously enabled channels allocated. A batch owns its bands until it gathers the complete result. | Charge before allocation; if refused or mismatched view, draw into a drawer's own set. Four spare band sets can be kept for reuse. |
| Contribution: drawer `Acc`, staged batch and mailbox | Each full set contains 8(WL + ZT) bytes of u16 maps plus dirty row bounds, statistics and batch identities. The drawer transfers a set to the mailbox; only whole batches are published. Up to eight spare sets are reused. | Contribution charges bound live sets, staged and in flight. The set for the screen holds at most 144 whole batches (`HELD_BATCHES`: 16 a step over the eight-step `OUTPUT_HOLD` for a full output). Sets held for a later step are a separate bound: at most six for each batch a step (`later::HELD`). Clear or discard obsolete contributions with accounting, rather than growing an unlimited queue. |
| Contribution: software Average runs | Two f32 vectors (`first` and `b`) of 3600 points for each channel that is on, since `average_frame` resamples every frame to 3600 points: 28 800 bytes a channel, not 8P, plus run metadata. Each run carries a contribution charge until the frame loop takes it; the runs not yet taken share their bound (`RUNS`, 64) with the sets. | Reserve run charges in advance; decline admission without room. Apply runs in record order. |
| Frame loop: current phosphor and zoom | 8(WL + ZT) bytes, owned across steps. On minimum persistence a replacement set can be swapped in; other modes renew and add into the resident maps. | One current picture, not a queue. Keep it when no complete eligible batch is ready; reject stale mapping contributions. |
| Frame loop: CPU canvas | 4 times canvas width times canvas height bytes in `Canvas::px`. Reused for composition and copied row-wise into the free display buffer. | No queue of canvases. Hold the picture when no output slot is free. |
| GPU helper: command and image staging | `Rec` carries commands (count times size of `Cmd`), image words (4 times count), and font references. The GPU client owns a 96 MiB shared arena; submissions keep their input valid until completion. | Bounded arena and job protocol; no unrestricted backlog. GPU errors abandon the submission and the helper must retire before its output is reused. |
| Presentation: DRM output / `Scanout` | Three kernel-allocated scan-out buffers, each with payload pitch times mode height (actual allocation is the driver's returned size). Charged from reservation for CPU or GPU fill through pending flip and shown state, released after a later flip retires it. | Refuse a new fill when no slot is free. Hold the displayed picture. A failed GPU collect pins its slot until the helper is reaped. |

Source references for these lifetimes: [DMA allocation](../../hal/src/dho/bus.rs),
[batch hand-off and queue](../../ui/src/board/dho/hw/batch.rs),
[draw pipeline](../../ui/src/drawpipe.rs), [bands](../../ui/src/drawpipe/bands.rs),
[Average](../../ui/src/drawpipe/average.rs), [phosphor](../../ui/src/wave.rs),
[canvas](../../ui/src/gfx.rs), [GPU client](../../ui/src/gpu.rs),
[DRM buffers](../../ui/src/drm.rs), [scan-out state](../../ui/src/scanout.rs).

## Back-pressure and completion

The [ledger](../../ui/src/drawpipe/ledger.rs) separates Transport, Samples, Retained, Contribution and
Presentation. The source reserves credit before acquisition; the worker hand-off moves ownership rather than
copying B S bytes. Worker notification channels have 16 batch references each; these are not 16 additional
DMA buffers per worker. When a channel is full, its notification is skipped; other claimers take the frames
from the shared batch, or the remaining frames are dropped and counted. Claims and the live-batch bound limit
outstanding work. The acquisition thread draws its own share while it waits for the next batch. A reservation
refusal is a lost arm opportunity, not an acquired record. A read failure or a filtered record must not be counted
as a contribution.

The newest tap carries capture identity independently of the drawing lease. Retained STOP data belongs to
the kept record, not the DMA buffer. Readers of retained samples can outlive the batch. A vector copy pays
for its own full allocation; an immutable shared allocation stays live until its last reader. START must not
reuse source storage that still has a Samples charge. Retained records and completed maps do not themselves
block START. See [retained slots](../protocols/acquisition-start.md#retained-slots-and-stop-confirmation).

A batch's final claim does not mean a finished picture. Batch completion waits for all claimed work, folds the
staged maps, and signals the screen. The screen merges a whole batch under the admitted view generation or
rejects it; it does not clear a valid same-view picture just because no new batch arrived. A late batch may
appear at a later step. Output retirement is separate from batch completion: a composed frame is not a
displayed frame until the output takes it, and a displayed buffer is not free until it retires.

## Cost and measurement boundary

Derived per batch, the transport moves B S bytes of wire payload into host memory; lending adds zero
payload-copy bytes. Decoding a frame writes 4P bytes of floats, and a separately cloned newest frame adds
another 4P bytes of writes. Native drawing avoids the full float expansion but still reads codes and updates
count planes. A full plane fold visits up to 4(WL + ZT) u16 counts per set; dirty bounds can reduce this work.
CPU presentation copies at most four bytes per canvas pixel into the output (plus composition writes).
Actual bytes touched depend on the adapter, persistence, zoom, channel selection and hardware read plan.

For an interval d seconds, derive link payload rate as the sum of actual read lengths (including optional
rereads) divided by d, record rate as acquired records divided by d, and displayed record and picture rates
from their separate counters. Use actual transferred bytes, not visible pixels or decoded float bytes, for
link utilisation. The PCIe Gen1 x4 theoretical payload ceiling before protocol overhead is 1 GB/s (derived
from 2.5 GT/s per lane and 8b/10b encoding); this is not measured usable bandwidth. Actual rates, shares,
allocation high-water marks and latency under full queues remain to be measured on a unit with matched
settings, input and build identities. See the [benchmark procedure](../draw-pipeline-plan.md#benchmark-plan).
