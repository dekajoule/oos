# Draw-from-codes memory budget

This is a source-level budget of the batched drawing route on the DHO800/900 that draws Lines and Dots from the
read-out codes into shared bands, not a measurement of RAM bandwidth on hardware. Which frames take that route is
stated under [Which frames take the codes route](#which-frames-take-the-codes-route). A frame means one acquired
record; a batch contains B such frames. The screen can consume several batches in one refresh. The budget excludes
the framebuffer, GPU textures, allocator overhead and other UI services. See [the architecture](architecture.md)
for the boundaries of the drawing pipeline, and the [acquisition cost note](acquisition-cost-note.md) for the path
from the host link to the codes-only frame this route starts from.

## Storage and ownership

Use W=970, H=448 for a screen-sized main picture, P=W*H=434,560 pixels and C for active channels (1 or 4).
A plane is row-major unsigned 16-bit counts, not a decoded sample array. All sizes below are payload bytes,
not allocator capacity or resident memory. For a different map size, including zoom, use its own W and H.

| Reused storage | Payload | Owner and lifetime |
|---|---:|---|
| Screen phosphor, main | 4*2P = 3,476,480 | Screen; survives refreshes, replaced on size change |
| Screen phosphor, zoom | 8*Zw*Zh (8 when off) | Screen; separate picture when zoom is enabled |
| Acc contribution, main | 3,476,480 | One set for a batch's bands, gathered at the barrier, plus one per drawer that draws frames of it outside the bands; pending publication or merge; all four planes allocated even for one channel |
| Acc contribution, zoom | 8*Zw*Zh (8 when off) | Same set; matching dimensions reused |
| Acc dirty row bounds | 64 | Eight pairs of u32 row bounds for the main and zoom maps |
| Batch bands, main | 2PC = 869,120 / 3,476,480 | Shared by all drawers of this batch; allocated on first use per active channel |
| Batch bands, zoom | 2*Zw*Zh*C | Second shared picture only when enabled |
| Band dirty row bounds | 32 per band | Part of each band, four pairs of u32 row bounds |
| Lines spans | 4W = 3,880 per lane | Per drawing thread, two i16 arrays; grow on demand, retained across records |
| Dots row lookup | 131,072 per table | Per drawing thread, 65,536 u16 entries per mapping; up to eight retained (1,048,576 bytes) |
| Trigger scratch | 4T | Per drawing thread, T decoded f32 samples of trigger source; grows to high-water capacity |
| Measurement pieces | 16,384 | Per drawer, reused 4096-f32 decode window for statistics |
| Measurement edge scratch | 4N | Per drawer, N samples of measurement edge source, near window or whole lane; retained high-water |
| DMA read buffer | 4096*ceil(D/4096)+8192 | Board acquisition loop; D-byte largest request, page-aligned region with padding; lent immutably until last reader returns it |
| Separate raw DMA buffer | Same formula, own high-water D | Board acquisition loop; for raw read-back when required |

The four column bands are 243, 243, 243 and 241 columns wide. Their per-channel allocations are respectively
217,728, 217,728, 217,728 and 215,936 bytes. Their sum is exactly one plane, not four full planes.
Maps of channels used on an earlier batch can stay allocated even when those channels are switched off.
Each band has its own mutex, and a drawer that encounters a held band tries the others first.

The screen and Acc allocations are in [wave.rs](../ui/src/wave.rs) and [drawpipe.rs](../ui/src/drawpipe.rs).
[Bands](../ui/src/drawpipe/bands.rs) are taken from matching spares, gathered and cleared at the batch barrier;
the mailbox retains at most four spare band sets and eight spare Acc sets. Drawers can also hold local spares.
These limits are counts, not byte limits. The ledger in [ledger.rs](../ui/src/drawpipe/ledger.rs) limits outstanding
contributions (3*(workers+1)+2+64, or 81 for four workers plus the acquisition helper); it does not include every
uncharged spare. Multiply the per-set size by the number of sets, not by the number of frames. With zoom off, one
screen, one Acc and one newly allocated band set need 7,822,096 bytes for one channel or 10,429,456 for four,
counting only their plane payloads and both 8-byte zoom placeholders.

The Lines scratch in [fastdraw.rs](../ui/src/fastdraw.rs) has a single-lane cache and a multi-lane cache that can
coexist. The latter needs 15,520 bytes for four lanes at W=970; the band kernels index spans in global columns,
so the scratch is not divided by four. Dots caches one table per distinct mapping (131,072 bytes for one channel,
524,288 for four, before previous mappings or zoom). The trigger scratch in [refine.rs](../ui/src/drawpipe/refine.rs)
normally decodes only the near window; a wide search can grow T to the whole trigger source. Filtered trigger
coupling also uses this scratch for the sampled mean. The optional measurement caches are distinct from the
trigger cache ([measure.rs](../ui/src/drawpipe/measure.rs)); other measurement windows can allocate temporary
decoded vectors. None of these caches is a full decoded copy of every lane. The software Average has its own near-trigger scratch and run buffers, outside the Lines/Dots route.

[BatchRun](../ui/src/board/dho/hw/batch.rs) and [DmaBuf](../hal/src/dho/bus.rs) retain the DMA allocations across
reads: one reading and up to two lent buffers, plus the separate raw buffer. A batch's frames refer to slices of
the shared read-out; no per-drawer DMA copy is needed. D is the actual batch read length, including its layout
overhead, not necessarily 2*B*C*n. For example, a packed batch of 16 records of 10,000 codes per channel before
layout overhead is 320,000 bytes at one channel or 1,280,000 at four, requiring 331,776 or 1,290,240 allocated
bytes per DMA buffer respectively. For a locked live batch the plan bounds D by `LOCKED_BYTES`, three reads of
4 MiB per read-out buffer ([plan.rs](../ui/src/board/dho/hw/plan.rs)); SINGLE, the zone trigger, the hardware
average and other plans set their own bound. The newest record can be decoded separately into f32 channel vectors
(4*C*n bytes for equal lengths) for the screen and other consumers. Record descriptors, retained records and
measurement folds have variable lengths; they are not fixed raster or DMA allocations.

## Which frames take the codes route

[`draw_range`](../ui/src/drawpipe.rs) draws a frame from its read-out codes into the batch's bands only when all of
these hold:

- The frame's read-out is at least `CODES_MIN_BYTES` (64 KiB, all channels of the record together), or the view
  draws Dots in the time domain (Dots On) and has no per-frame measurements.
- The view has no per-frame measurements (`framestats::folds_for` is empty).
- The board gives a view of the read-out words for the frame (the batch's code layout).
- The main picture is dense (`codes_route`): at most half a column per sample, and not envelope, roll, scan or a
  record drawn from its points (`wave::drawn_as_record`). With the zoom on, the zoom picture is dense too.
- The ledger admits the batch's band set.

A frame that meets the first and third conditions and the density conditions, but has per-frame measurements or no
admitted band set, is drawn from its codes into the drawer's own Acc set instead. Every
other frame is first decoded into f32 channel vectors (4 bytes per sample and channel written, then read again by the
drawing) and drawn into the drawer's own set. Lines records below 64 KiB, such as one channel of 10,000 samples
(20,000 bytes), are therefore decoded first, as are frames with a sparse main or zoom picture. The traffic table below
covers the band route only.

## Bytes moved per acquired frame

The table counts logical payload accesses, not cache lines, write-allocate traffic, SIMD padding or PCIe
protocol overhead. Assume packed 16-bit codes, n samples per channel in the displayed window, zoom off, warmed
caches and no trigger, measurement or newest-record decode work in the numbers. The physical read can be larger
than the useful codes when layout, decimation, cropping or padding differs.

| Operation | One channel | Four channels |
|---|---:|---:|
| Useful input from DMA per frame | 2n | 8n |
| Lines: nominal code reads | 2n | 8n |
| Lines: count plane read + write, Q processed pixels per channel | 4Q | 16Q |
| Lines: full-plane count traffic (Q=P) | 1,738,240 | 6,952,960 |
| Dots: code reads, row-table reads, extrema pass | 6n | 24n |
| Dots: count plane read + write, R hits/runs per channel | 4R | 16R |
| Dots: worst visible sample hits (R=n), including code/table/extrema | 10n | 40n |
| Batch gather (full dirty maps), amortised | 4,345,600/B | 17,382,400/B |
| Additional full-map move of a contribution, amortised | 4,345,600/B | 17,382,400/B |
| Additional full-map add without clearing source, amortised | 3,476,480/B | 13,905,920/B |

Lines form extrema/spans by column, then deposit saturated counts, either scattering or sweeping rows. Q is the
number of scattered hits or pixels visited in the sweep rectangle, at most P per lane for a frame. The sweep also
reads two span values per processed pixel (4Q bytes per lane). The two span arrays occupy 4W bytes per lane, with at
least one initialization and a read of the resulting spans; repeated column/row reads, extrema updates and joins
at column and band edges add work beyond the nominal code reads. Thus the table isolates the plane traffic rather
than claiming an exact total for Lines. Dots use a row-table lookup for each code and can combine runs into one
pixel update. The separate extrema pass in [fold.rs](../ui/src/drawpipe/fold.rs) establishes dirty row bounds;
it can read all lanes together, or separately for layouts without a shared words view. It scans the whole lane,
so substitute its actual length if the visible window is smaller. Inactive lanes or padding in an interleaved
read may also be fetched.

For n=40,000 the record is 80,000 bytes at one channel and 320,000 at four, both above `CODES_MIN_BYTES`, so with
no per-frame measurements and a dense picture Lines take the band route at either channel count (at n=10,000 a
one-channel Lines record, 20,000 bytes, would be decoded first). The nominal input read plus full-plane updates for
Lines is then 1,818,240 bytes at one channel and 7,272,960 at four, plus span and boundary work. Dots with every
sample visible and no combined hits is 400,000 and 1,600,000 bytes respectively. These are illustrative cases, not
typical waveform costs. A trigger search
adds code reads and decoded scratch writes and reads, and a table miss adds a table fill. Zoom draws a second
picture with its own window and bounds from the same DMA codes, not a second PCIe transfer.

[Map folds](../ui/src/drawpipe/maps.rs) scan dirty ranges in 64-pixel blocks. A full nonzero move reads the
source and destination, writes the sum and clears the source (8 bytes/pixel), after a source scan (up to another
2 bytes/pixel); an add omits the clear (6 bytes/pixel plus the scan). A clear, the scan and the zeroing, can cost
4 bytes/pixel. Empty blocks avoid destination updates. Gather moves the band pixels into one Acc at the barrier,
once per batch, not once per record or drawer. Publication may fold another
contribution and the screen may merge or exchange maps; the additional movement depends on which route is
taken. A discarded set may need clearing. The table gives separate costs rather than assuming all folds run
for every frame. Decay and screen composition depend on refresh cadence, not record rate.

These figures describe code and allocation policy as implemented. Actual bytes per second, records per second,
PCIe utilisation and cache/memory traffic remain unmeasured on hardware. They require a matched unit run;
a host check of this documentation establishes none of those performance figures.
