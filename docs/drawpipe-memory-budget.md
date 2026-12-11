# Draw from codes: memory budget

This is a source-level accounting of the native-code YT drawing path, not a benchmark.
See [architecture](architecture.md) and [draw pipeline](draw-pipeline-plan.md). A record is
one acquisition; a batch holds several records, and a screen frame can consume several batches.
The display cadence is not the acquisition cadence.

## Retained storage

Let W and H be picture dimensions, C the active channel count (1 to 4), N the samples
per channel in one record, F the actual record size including padding (Feed.fb), and B
the records in a batch. The example below uses W=970, H=448. Sizes are payload bytes,
not allocator capacity, alignment, metadata or operating system accounting.

| Buffer (source) | Size | Owner and lifetime |
|---|---:|---|
| Batch read buffer (board/dho/hw/batch.rs, hal/src/dho/bus.rs) | round up B*F to 4096 + 8192 | Acquisition producer reserves and reuses DMA buffers; the pool has three, loaned to drawing until the last claimed record range drops its lease. |
| Additional raw read buffer (BatchRun.raw_dma) | Same reserve rule, sized to the separate raw read | Acquisition worker; retained across reads, grows on demand. Not necessarily the same size as the batch. |
| Full picture (wave.rs, Phosphor) | 2*4*W*H = 3,476,480 | Screen owns its picture; each full accumulator (Acc) also owns four maps even with one active channel. |
| Zoom picture (Acc.phz) | 8*Wz*Hz; 8 with zoom off | Same owner as main picture, separate dimensions and lifetime. |
| Band maps (drawpipe/bands.rs) | 2*C*W*H = 869,120 or 3,476,480 | One batch's band set, partitioned into disjoint column ranges (four in the example); returned to mailbox for reuse. Allocation is lazy per channel and previously allocated channels are retained. A separate zoom band set costs 2*C*Wz*Hz when enabled. |
| Line spans (fastdraw.rs, SPANS) | 4*W = 3,880 | Thread-local lower and upper i16 bounds, grown to the largest column index seen and reused. |
| Grouped line spans (LANES) | 4*C*W = 3,880 or 15,520 | Thread-local per-lane bounds for the shared interleaved-code scan. Can coexist with SPANS. |
| Dot row lookup (ROWS) | 2*65536 = 131,072 per mapping | Thread-local cache, up to eight mappings (1,048,576 total). One and four distinct mappings need 131,072 and 524,288 respectively; zoom and changed settings may fill the other entries. |
| Trigger refinement (drawpipe/refine.rs, TRIG) | 4 bytes per decoded sample in the search window | Thread-local reusable f32 scratch, grows with the largest requested window. Also used for the subsampled trigger mean. |
| Worker frame (drawpipe.rs, Frame) | Metadata on code route; decoded fallback 4*N per decoded channel | Worker reuses its frame across records; newest-record publication and helpers may retain separate decoded data. |

The native record is borrowed from the batch: no full float array is required to draw
it. The decoded fallback and newest-record consumers are not free, but are separate
from the native deposition budget. The worker queues hold up to 16 batch references each,
not 16 copies of the raw records. The read plan caps the ordinary locked batch at three
4 MiB reads. At that ceiling a reserved DMA buffer is 12,591,104 bytes, or 37,773,312
for three, excluding the extra raw read buffer.

A full Acc with zoom off is 3,476,488 bytes of maps. The mailbox retains up to eight spare
full accumulators (27,811,904 bytes), plus live/staged accumulators and worker-local spares.
It retains up to four spare band sets (13,905,920 bytes if all channels have been allocated).
These are reuse limits, not a total process memory cap. Band widths in the example are
243, 243, 243, 241: each channel needs 217,728 bytes in each of the first three bands
and 215,936 in the last. Bands collectively cover one picture, not four pictures.
When banding is enabled on the Lines path, the batch owns the bands rather than one
full picture per drawer. Dots uses private full accumulators. No difference plane is
allocated by the native whole-span Lines path.

## Bytes moved per record and screen frame

Count logical payload reads and writes, not DRAM transactions. A u16 saturating add
reads and writes two bytes each. Cache hits, write allocation, SIMD loads, metadata,
trigger search, statistics, newest-record decode, zoom and screen rendering are not
included in this deposition subtotal. Include acquisition's DMA write separately,
since those bytes cross the host link once, regardless of how often the CPU reads them.

For the common dense Lines column walk, let Q be reached columns, V the nonempty
visible spans, P the sum of their heights, and J the number of preceding-sample
joins per channel. For contiguous interleaved one-word lanes without padding the
direct-column route has:

* Input: 2*N*C bytes read for the extrema, plus 2*J*C for joins.
* Span scratch: 4*Q*C bytes of empty bounds, 4*V*C bytes of final bounds,
  and 4*Q*C read at deposit.
* Map: 4*P bytes, where P counts pixels over all channels.
* For the alternative row sweep, replace the deposit reads and map accesses by
  8 bytes per visited pixel of the swept bounding rectangles, including empty
  positions. The source chooses between the routes by span density.

For Dots, let S be visible samples over all lanes and U the number of map updates
after equal-row runs are combined. The code walk reads 2*N*C bytes, row lookups
read 2 bytes per mapped sample, and map updates cost 4*U. The additional native
extrema pass for dirty row bounds reads up to another 2*N*C. Clipping and runs
reduce updates; table construction on a cache miss writes 131,072 bytes per mapping.

Example: N=12,500, F=2*N*C (no header or padding), all W columns reached,
one visible pixel per column for Lines, J=W-1, and all samples visible with no
coalescing for Dots. These are arithmetic examples, not measured captures.
The workers take the native route only for a record of at least 64 KiB (`CODES_MIN_BYTES`
in drawpipe.rs) and, below that, for Dots when no per-frame measurement is on (`draw_range`).
The 25,000-byte one-channel record of the example is therefore decoded first for Lines,
so its Lines 1 ch column is the native route's arithmetic, not the route that record takes.
The 100,000-byte four-channel record takes the native route.

| Bytes per acquired record | Lines 1 ch | Lines 4 ch | Dots 1 ch | Dots 4 ch |
|---|---:|---:|---:|---:|
| DMA write | 25,000 | 100,000 | 25,000 | 100,000 |
| Code read including joins or dirty bounds pass | 26,938 | 107,752 | 50,000 | 200,000 |
| Scratch or row lookup | 11,640 | 46,560 | 25,000 | 100,000 |
| Map read/write | 3,880 | 15,520 | 50,000 | 200,000 |
| Total | 67,458 | 269,832 | 150,000 | 600,000 |

There is also batch-level map traffic. The dirty-block map transfer in
drawpipe/maps.rs scans 64-pixel blocks: for a move, read 2 bytes per scanned
pixel and another 8 per pixel in nonzero blocks (source reread, destination
read/write and source clear). A full dirty picture therefore costs at most
10*W*H*C = 4,345,600 or 17,382,400 bytes per move. An add without clearing
costs at most 8*W*H*C = 3,476,480 or 13,905,920; a clear costs at most 4*W*H*C =
1,738,240 or 6,952,960. These are per operation, not per record.
Band gather covers disjoint regions of the same destination, so the per-gather
bound is one picture. Dots may fold multiple private pictures per batch.

For a screen frame consuming R records, multiply the record subtotal by R and
add the actual dirty-block traffic of its batch gathers, folds, clears and screen
merge. For example, one batch of 16 records per screen frame, with one full
dirty move and no other map operations, gives:

| Example screen frame | 1 ch | 4 ch |
|---|---:|---:|
| Lines | 5,424,928 | 21,699,712 |
| Dots | 6,745,600 | 26,982,400 |

Additional merges and zoom add separate map traffic. Partial dirty regions
reduce the bound. A frame with no new acquisition has no record traffic but can
still render or decay its picture. The figures exclude the displayed framebuffer,
which belongs to the renderer, not to the drawing workers.

The link payload for this example is only R*F, or 400,000 and 1,600,000 bytes
respectively per screen frame; do not charge map traffic to PCIe. The link side
up to the codes-only frame is in the [acquisition cost note](acquisition-cost-note.md). Actual record
sizes, batch sizes, dirty areas, transfers per screen refresh and rates must be
measured on the unit. No hardware throughput or timing has been verified here.
