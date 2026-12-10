# Acquisition path cost to a codes-only frame

This note describes the merged DHO hardware batch path, at the source level. It is not a throughput measurement.
Counts below are **derived from the code**, not measured memory-bus traffic. Let N be the number of uncompressed
points per channel in the played window. The table assumes all channels in the ratio are enabled, no header, no
compression, no short minimum play, no exceptional read, and a batch accepted by the drawing workers. The two
columns describe one record, not a whole batch. Allocation, cache lines, kernel and driver copies, register traffic,
trigger checks, drawing and the newest record's separate volts decode are outside these byte counts.

| Stage | One channel: bytes read / written, copies and work per record | Four channels: bytes read / written, copies and work per record |
|---|---|---|
| FPGA to host read buffer | `ceil(2N / 8) * 8` link bytes / same buffer bytes; one transfer; read calls cover the padded stream | 8N link bytes / 8N buffer bytes (no padding); one transfer; read calls cover the padded stream |
| Batch handoff and frame view | 0 sample bytes / 0; no sample copy; swap the buffer and select a frame slice | 0 sample bytes / 0; no sample copy; swap the buffer and select a frame slice |
| Codes-only frame and layout | 0 sample bytes / 0; no sample copy; clear channel vectors and set fixed-size metadata and one lane mapping | 0 sample bytes / 0; no sample copy; clear channel vectors and set fixed-size metadata and four lane mappings |

The first row counts payload at each end of the transfer, not two PCIe transfers. Actual memory traffic and whether
there are driver-side copies are **not yet verified**. Each frame in the stream is padded to an eight-byte stride;
therefore actual ordinary link bytes per record are `ceil(2N / 8) * 8` and `ceil(8N / 8) * 8` respectively. A
header adds 16 bytes before rounding. A minimum raw play can transfer more than its requested window. Compression,
window selection, retries and extra reads change the accounting. The [frame geometry](../hal/src/dho/seq/frame.rs)
calculates those sizes, and [the read buffer](../hal/src/dho/bus.rs) fills a reusable allocation in bounded reads.
The [batch handoff](../ui/src/board/dho/hw/batch.rs) swaps that buffer into the workers; the
[codes-only constructor](../ui/src/board/dho/hw/decode.rs) creates metadata and a layout without decoding samples.
It refuses headers and compressed frames. [The drawing pipeline](../ui/src/drawpipe.rs) has further route gates and
falls back to decoding when the codes route does not apply. Its newest record is also decoded for the UI; the
[decoder](../hal/src/dho/seq/samples.rs) writes four-byte floats per enabled sample. Those costs must not be
mistaken for zero just because the worker's frame is codes-only.

The [matched PCIe cold boots](protocols/fpga-boot.md#matched-pcie-cold-boots) verified on a DHO924S on
2026-12-02 that the Gen1 link negotiated 2.5 GT/s x2, despite the root port advertising x4. After 8b/10b encoding
and before PCIe protocol overhead, the negotiated link's theoretical ceiling is **500,000,000 bytes/s** per
direction (**derived**). Gen1 x4 would theoretically provide 1,000,000,000 bytes/s, but four lanes were not
negotiated. This ceiling applies to the [current device tree](../kernel/dts/rk3399-rigol-dho900.dts), which
requests Gen1 and four lanes. A Gen2 x2 negotiation would double the ceiling. At R transferred records/s and ordinary stride S bytes, the payload share of the negotiated ceiling
is `100 * R * S / 500,000,000` percent. Thus, ignoring padding, the one-channel and four-channel shares are
`100 * R * 2N / 500,000,000` and `100 * R * 8N / 500,000,000` percent. These are payload shares, not measured
link utilization, and the practical ceiling is lower. Bytes/s, transferred records/s, actual link share and time
per stage are **not yet measured for this path**. A matched unit run must measure them with its window, channel
mask, batch size and mode recorded; a host test cannot establish scope throughput. The layout and the padding
observations are documented in [horizontal configuration](protocols/horizontal-config.md) and
[record play](protocols/record-play.md).
