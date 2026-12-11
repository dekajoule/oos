# Acquisition start (RUN / SINGLE / STOP, auto trigger)

Status: arming, the done flag, batches, deep records and the read rules at the end of this file are verified on the unit where
they say so. Anything else is not yet verified on hardware. "Assumed" marks an interpretation.

The read-out is the **play** path (0x400c play mode, then FSM start). The FSM replays a stored frame. A new acquisition needs the
**record** set-up (0x400c record bits + the frame window in 0x4010/0x4014/0x4018) before the FSM start. So a repeated read-out
gives no new frames. Every frame needs a full stop/arm cycle, also in RUN.

Conventions below: `sN` = the software copy of register N (last value written; for 0x4034 and 0x4080 the copy holds the last
value *read*). "RMW" = write the copy with bits changed. Time values are in **femtoseconds**, the register ticks are 4 ns,
6.4 ns and 1.6 ns.

## 1. Sequences and register writes

### States

| operation | what it does |
|---|---|
| STOP | read 0x4034 and clear the status (2), stop sequence, clear the averages (0x10b4 pulse), read the recorded range (`roll-mode.md` 4.1) |
| RUN | configuration, run sequence with type 2 |
| SINGLE | stop sequence, display clear, clear the averages, configuration, run sequence with type 3 |
| re-configuration | stop sequence, then RUN again (SINGLE if the sweep is single) |
| scan sweep done | stop sequence, configuration (`roll-mode.md` 5) |

Run sequence types: 2 RUN, 3 SINGLE, 4 play window, 5 play last, 11 record (segmented memory, not needed here).
Trigger sweep: AUTO, NORMAL, SINGLE.

### Configuration (once per RUN/SINGLE command, not per frame)

Compute the parameters (`hz::prep`), then for RUN/SINGLE the SPU filter (ADC part), the acquisition block, the horizontal block,
WPU, WAU, and always the SCU block.

- Acquisition block (`acq::configure`): channel mode, ADC order, LA enable, analog/LA stream select (0x4008 bit23/24),
  channel sample delays, pre-processing reset, invert, band filter, sample rate (0x10d0-0x10d8), LA sample rate, acquire mode,
  average parameters, pre-sample compensation (0x404c), anti-alias, record depth (0x10e4 = memsel), pre/post (0x4050/0x4054),
  **segment size (0x10e0)**, DVM, and in some branches the channel scale (AFE, out of scope here).
- Horizontal block: wave range (0x1100/0x1108/...), sinc/linear interpolation, delays, compression,
  **TX length: 0x11f0 = roundup8(len)** (live TX size per channel group).
- SCU block: zoom enable, roll/scan bits (0x4008 bit17/22), **auto trigger** (section 3).

All of these are configuration registers that keep their value. After a warm hand-over they are still what the stock system set.

### Run sequence (per command AND per frame)

```
chmask = the 0x4008[3:0] nibble (1 = CH1 only, 0xf = all)
stop sequence
if roll or scan: FSM start with chmask; return                 ; roll/scan: FSM start only
s     = ping-pong slot 0/1
n     = (type == 3) ? 1 : frames per batch (>= 1)               ; also 1 in mask/pass-fail mode
first = (s == 0) ? 0 : max_frames
slot[s] = {first, first, first+n-1, segment size}
set_run(chmask, type, memsel, n, w4=first, w5=first, w6=first+n-1, x7=0, stack=0)
```
(stack = the ultra acquisition value, in ultra mode only. One case needs a single extra 20 ms sleep here, its condition is not known.)

Evidence for the slot model, verified on the unit: in STOP 0x4014 = 0x1380, 0x4010 = 0x141f (160 frames from max_frames 0x1380);
while running 0x4010/0x4014 alternate between {0..0x9f} and {0x1380..0x141f}.

### Set-up `set_run(fsm, type, memsel, n, w4, w5, w6, x7, stack)`

```
cnt = max(1, min(n, w6 - w5 + 1))
0x4008 = s4008 &= ~(1<<17)          ; roll off
0x4008 = s4008 &= ~(1<<22)          ; scan off
switch type:
  2, 11: record_seq(x7, w5, cnt, stack)       ; RUN
  3:     record_seq(x7, w5, cnt, 0)           ; SINGLE
  4:     play window (below)                  ; read-out of stored frames
  5:     0x4004 = s4004 &= ~4; 0x4004 = s4004 |= 4   ; play-last pulse
  6..10: nothing
0x4008 = s4008 = (s4008 & ~0xf) | fsm
0x4004 = s4004 |= 1                 ; FSM start
```

`record_seq(interval, first, cnt, t)` (RUN/SINGLE):

| # | register | value | note |
|---|---|---|---|
| 1 | 0x406c | `(t >> 11) / 3125` (= t / 6.4e6) with bit31 = (t > 6399999) | 0 in normal RUN |
| 2 | 0x4068 | `interval / 6.4e6` | 0 in normal RUN |
| 3 | 0x400c | `s400c = (s400c & 0x89ffffff) \| 0x30000000` | clears bits 30,29,28,26,25, sets 29+28 |
| 4 | 0x4010 | first | |
| 5 | 0x4014 | first | |
| 6 | 0x4018 | first + cnt - 1 | last frame index of the batch |
| 7 | 0x400c | `s400c &= ~0x10000000` | bit28 low again: bit28 is assumed to be the window load strobe |
| 8 | 0x400c | `s400c \|= 0x22000000` | record-seq mode (bit29 + bit25) |

Type 4 (play window): 0x4068 = x7/6.4e6, 0x406c = 0 (copy too),
0x400c = `(s & 0x89ffffff) | 0x30000000`, 0x4010 = w4, 0x4014 = w5, 0x4018 = w6, 0x400c &= ~bit28,
0x400c = `(s & ~bit26) | 0x60000000` (play mode, bit30 + bit29).

0x400c bits: bit31 segmented record (0xa0000000 | bit26), bit30 play, bit29 enable (assumed), bit28 window strobe,
bit26 option flag, bit25 record-seq (normal acquisition ring), bit24 seq play. Values: 0x22000000 in STOP (last write = arm),
0x60000000 while running (last write = play of a frame).

### Stop sequence `stop(f)`

```
poll 0x4034 bit13 (FSM stopped): if 0, sleep 1 ms and read again, at most 10 reads (~10 ms); continue anyway
set_stop(0)                      ; 0x4004 = s&0x7ffffffe ; 0x4004 = s ; 0x4004 = s&0x7ffffffb
if f: set_stop(1); info clear    ; set_stop(1) = same 3 writes with bit31 set in the 2nd; 0x4080 bit31 pulse
else: 0x4004 bit30 pulse
SPU reset                        ; 0x1000 bit0 pulse
TX reset                         ; 0x1000 bit4: clear, set, clear
set_stop(0)
```
`stop(1)` does **not** pulse 0x4004 bit30, only `stop(0)` does. "Stop sequence" without an argument means `stop(1)`
(`scu::stop_sequence`, 17 writes plus the poll, see `record-play.md` 1.4). `set_stop` clears 0x4004 bit2 (play-last), so an arm after a
read-out starts clean.

### Recovery after a failed C2H read

After a failed mandatory analog read, raw replay, STOP read, roll/scan read or segment read, the acquisition worker
stops before configuring or reading again. Roll/scan first applies `roll::stop` to leave streaming mode. Recovery
applies the existing 17-write stop sequence without its preceding poll, then checks 0x4034 bit13 at most ten times,
in service steps of at most 20 ms. As in the start sequence, a readable status without STOPPED after ten polls permits
reconfiguration. An all-ones status is a link fault: it backs off and retries the stop instead. Repeated transfer
failures also back off from 1 s up to 30 s. A successful mandatory read ends that series.

Optional LA, live-compression and deep-window raw re-reads report failures and retain the analog batch. LA reads stop
after three consecutive failures until the next configuration. Timeout failures still count in `dma timeouts`.
A segment read failure retains completed segment readings, timestamps from successful plays in the failing batch
and the last shown record. A failed STOP replay abandons its pending view and ring record so reconfiguration and
RUN can resume after recovery. A republished STOP view cannot block the hold path without a retained replay record.
A failed segment generation stays Done despite a stale RUN poll; abandoned read requests are cleared. Only a new
recording generation may start another capture. If RUN advances during the failing transfer, recovery retires only
the abandoned generation and keeps that newer request pending.

Calibration and generator changes wait during recovery and backoff: calibration owns the FPGA and AFEs, and a
generator change disarms capture and aborts segments. Measurement side jobs and configuration wait too. STOP requests
are acknowledged while other capture requests stay pending. This recovery policy is **not yet verified on hardware**;
the stop writes and status bit are the behaviours described above, and host tests use an injected clock and bus faults.

### SINGLE / STOP

- SINGLE = RUN with type 3 and n = 1; register-wise identical to a type-2 arm with cnt = 1. After the first successful
  frame go to STOP.
- STOP = stop sequence (plus a status read and 0x4034 clear for the UI). Nothing else is written.

## 2. Detecting the finished acquisition, fetching the frame, re-arming

Completion is polled. OOS uses `/dev/xdma0_bypass` and `/dev/xdma0_c2h_0` only, and the read is a plain blocking `read()`.

### Run loop

At start: 0x1010 bit31 = 0 (header on). Loop while RUN or SINGLE and channel mask != 0:
1. Read a frame (analog; the chunk read for roll/scan, `roll-mode.md` 2.2).
2. Result:
   - frame read: for RUN, not roll: **run sequence = immediate re-arm**, no sleep. For SINGLE: STOP.
   - nothing ready: sleep 9 ms and try again; SINGLE: 10 ms.
   - others: retry immediately.

### Frame read (analog)

```
0x4008 bit23 = 1, bit24 = 0                    ; analog stream on, LA stream off
cnt = frame request (below)                    ; < 1 -> nothing ready (sleep 10 ms first if timebase > 1 ms/div)
if len < 8 -> nothing ready
read(c2h, cnt * (16 + 2*ratio*len [+ 16 + 2*ratio*zoomlen if zoom]))
de-interleave, header = 8 words                ; 16-byte header per frame
```
with ratio = the interleave factor of the channel set, len = the analog display length. With 0x1010 bit31 = 0 the FPGA sends a
16-byte header in front of every frame (live path); with bit31 = 1 there is none (export path; the read-out verified on the
unit has no header). So bit31 = 1 means "no header".

### Frame request (RUN, SINGLE, record)

```
read: valid = 0x4080 bit30, count = rd(0x4010) - rd(0x4014) + 1
(record or ultra mode: if (rd(0x4034) & 0x2320) == 0 -> valid = 0)   ; still running
if !valid: return 0               ; nothing ready -> poll again in 9 ms
if count < 0: count = 0
stop sequence
s = cur slot; mark slot s full, store count; cur slot = !s
count = min(count, frames per batch);  SINGLE: count = 1
set_run(fsm=chmask, type 4, memsel, count, w4=slot[s].first, w5=slot[s].first, w6=first+count-1, x7=0)
return count
```
The live path runs the stop sequence a second time before `set_run` (`record-play.md` 1.3).

So **done = 0x4080 bit30 set**, polled every ~9 ms. The number of frames is 0x4010 - 0x4014 + 1 (the FPGA updates the
0x4010 read-back to the last written frame). The stop sequence clears it again (info clear, 0x4080 bit31 pulse).

OOS polls bit 30 every 500 us (`hal/src/dho/seq/exec.rs`, `poll_step`). For the first record of a batch it first
sleeps until the earliest time that record can be complete: the arm (or `prearm`) plus memsel - pre samples at the
sample rate, at most 10 ms ahead. Around that time it reads every 50 us for 200 us, then goes on with the 500 us
polls, timed from the estimate or, if that is already past, from the start of the poll. An estimate less than 200 us
old still gets the rest of its window; an older one changes nothing. That adds at most five reads per batch, and a
stop request is still seen after 20 coarse polls (a port from fork release v0.2.2). On the unit (DHO924S,
2026-12-06) a RAM build ran nine views of `tools/device-bench.py` with the same pictures and records a second as the
installed build and no DMA timeout, with the auto trigger and no signal; the gain with a triggered signal is not
measured yet.

### Per-frame cycle in RUN (summary)

```
arm:   stop sequence; set_run(type 2) = 0x4008 roll/scan off, record_seq (8 writes), 0x4008[3:0] = chmask, 0x4004 |= 1
wait:  poll rd 0x4080 bit30 every 9 ms
play:  stop sequence; set_run(type 4) = play window 0x4010/14/18 + 0x400c play, 0x4008[3:0], 0x4004 |= 1
read:  one read() of cnt*(16 + 2*ratio*len) bytes from /dev/xdma0_c2h_0
arm again (ping-pong slot toggled)
```

### 0x4034 status (read; write only through the status clear)

| bit | use | observed |
|---|---|---|
| 13 | FSM stopped/idle; the stop sequence waits for it | STOP = 0x2000 |
| 4 | status 3 (lowest priority) | RUN 0x12 (armed, waiting for trigger) |
| 7 | status 2 | in 0x31c0 / 0x11c7 |
| 6 | status 4 (highest priority) | in 0x31c0 / 0x11c7 |
| 5 | status 0 | |
| 5, 8, 9, 13 | none set = acquisition still running | |
| 31, 30 | status clear (a, b): write `(last_read & 0x3fffffff) \| a<<31 \| b<<30`, then `& 0x3fffffff` | |

Status priority: bit6 -> 4, bit7 -> 2, bit5 -> 0, bit4 -> 3, else 1. Assumed names (the `:TRIG:STAT?` set): 4 AUTO, 2 TD
(triggered), 3 WAIT, 1 RUN, 0 STOP. The UI status path uses the status clear with a = b = 1, it is not part of the arm/read cycle.
Other observed values: 0x31c0 (bits 6,7,8,12,13), 0x11c7, 0x7, 0x12.

## 3. Trigger set-up the start depends on

### SCU auto trigger

| register | value |
|---|---|
| 0x4020 | `s4020` with bit0 = auto (sweep == AUTO); RMW of the low halfword. Hand-over value 0x2001 in RUN and STOP (bit13 from the mask functions) |
| 0x4060 | t1 / 4e6, t1 = clamp(20 x timebase, 1e13, 5e14) fs = 10 ms .. 500 ms (4 ns ticks) |
| 0x4064 | t2 / 4e6, t2 = max(holdoff, clamp(10 x timebase, 1e14, 2.5e14)) fs = 100 .. 250 ms |

Timebase in fs/div. Example 200 us/div: 0x4060 = 2500000 (0x2625a0), 0x4064 = 25000000 (0x17d7840).
NORMAL sweep = the same writes with bit0 = 0. `scu::auto_trigger` writes these.

### TPU edge trigger (source CH n = 1..4, slope rising)

| step | register | edge CH1 rising |
|---|---|---|
| time condition A off | 0x201c[26:24] = 0, 0x2020 = 0, 0x2024 = 0, 0x2028 = 0 (time limits / 1.6e6) | |
| time condition B off | 0x2034[26:24], 0x2038, 0x203c, 0x2040 = 0 | |
| SPU bypass | 0x205c bit12 = (coupling != DC or source > 8) | 0 |
| source A (a, ea, b, eb) | 0x201c[5:0]=a, [7:6]=ea, [13:8]=b, [15:14]=eb (a = 2n-2, b = 2n-1; falling swaps them) | 0x4100 |
| pattern A (2,1,2,1) | 0x201c[23:16] = 0xaa (falling: 2,0,2,0) | |
| mode 0 | 0x205c[4:0] = 0 (1 = both slopes via A and B) | |

Result 0x201c = 0x00aa4100, 0x205c = 0. Level: register CH1 0x2004, CH2 0x200c, CH3 0x20b8, CH4 0x20c0 (level B
0x2008/0x2010/0x20bc/0x20c4), upper code in [15:0], lower code in [31:16]. Code = 32768 + (level + offset) x 7500 / scale / g,
g = the channel's digital gain, clamped 1..0xfffe (7500 codes per division = the preamble's yinc of 1/7500 div). See `trigger.md`
2.3 for the exact formula with the hysteresis. Holdoff: 0x2088[18:16] = 4 (0x40000), 0x2084 / 0x2088[15:0] = holdoff / 6.4e6.
Force trigger: 0x205c bit5 pulse. The TPU registers are write-only (0x2034 reads 0).

## 4. OOS sequence: one auto-trigger acquisition with the left-behind configuration

Precondition: warm hand-over, the stock system configured RUN once (all configuration registers, TPU, auto trigger, TX size
in place), FPGA in STOP. OOS tracks the copies itself, starting from the hand-over values (`scu::Shadows::HANDOVER`):
s4004, s4008, s400c, s1000, s4080 (s4080 = last read of 0x4080). `chmask` from the settings, first = 0, n = 1.

### A. Arm (= run sequence, type 2, slot 0, n = 1), 29 writes

`scu::arm`. Verified on the unit.

| # | reg | value |
|---|---|---|
| 0 | read 0x4034 | until bit13 set (stop poll; OOS allows 30 ms, read only) |
| 1-3 | 0x4004 | s&=0x7ffffffe; s; s&=0x7ffffffb (`set_stop(0)`) |
| 4-6 | 0x4004 | s&=0x7ffffffe; s\|0x80000000; s&=0x7ffffffb (`set_stop(1)`) |
| 7-9 | 0x4080 | s&=0x7fffffff; s\|0x80000000; s&=0x7fffffff (info clear) |
| 10-11 | 0x1000 | s\|=1; s&=~1 (SPU reset) |
| 12-14 | 0x1000 | s&=~0x10; s\|=0x10; s&=~0x10 (TX reset) |
| 15-17 | 0x4004 | `set_stop(0)` again |
| 18 | 0x4008 | s &= ~(1<<17) |
| 19 | 0x4008 | s &= ~(1<<22) |
| 20 | 0x406c | 0 |
| 21 | 0x4068 | 0 |
| 22 | 0x400c | s = (s & 0x89ffffff) \| 0x30000000 |
| 23 | 0x4010 | 0 (first) |
| 24 | 0x4014 | 0 (first) |
| 25 | 0x4018 | 0 (first + n - 1) |
| 26 | 0x400c | s &= ~0x10000000 |
| 27 | 0x400c | s \|= 0x22000000 |
| 28 | 0x4008 | s = (s & ~0xf) \| chmask |
| 29 | 0x4004 | s \|= 1 |

Writes 1-17 are `scu::stop_sequence`, the same as the first part of the read-out. 0x4008 bit23 (analog stream) stays as the read-out
left it; it is also set while running (0x4008 = 0x4800001 observed).

### B. Wait

Poll `rd(0x4080)` every 5-10 ms until bit30 = 1 (store the read value as s4080), then `count = rd(0x4010) - rd(0x4014) + 1`
(expect 1). In AUTO the FPGA triggers by itself after t1 (10 ms at 200 us/div), so the wait should end within
~10 ms + pre/post-trigger time. OOS waits at least 2 s, and at least twice the record time + 500 ms. Diagnostic only: `rd(0x4034)` (bit4
waiting, bit6/bit7 triggered, bit13 FSM idle). If it never completes in NORMAL mode: 0x205c bit5 pulse (force trigger).

Verified on the unit: the arm works, done comes after 162 ms in that test and the FSM stops with 0x4034 = 0x3180.

### C. Read

**Before any raw read the pass-through writes are required** (`scu::passthrough`, `record-play.md` 6.1). Verified on the unit: without
them a read after an own arm stalls in all variants below, with and without a frame header: every play moves 0x4034 to 0x1187 and
the c2h read times out. The cause is the live compression, which leaves fewer TX points than 0x11f0 asks for (`record-play.md`
section 0).

Variant 1 (play last, `scu::readout`): the 28-write read-out, then one `read()` of 2N bytes. It plays the last recorded frame via
the play-last pulse. Its `0x400c &= ~bit25` turns the record-seq value 0x22000000 into 0x20000000 before the play-last. That
play-last plays the frame just recorded by A with bit30 clear is assumed.

Variant 2 (type-4 play, `scu::readout_play4`, the default in `seq::Settings`): window writes (analog stream on: 0x4008 bit23 = 1,
bit24 = 0; 0x1100, 0x1108, 0x11f0; 0x1010 bit31 = 1 for no header; 0x400c bit25 off), then the stop sequence (writes 1-17 of table
A), then the type-4 play: 0x4008 &= ~bit17, &= ~bit22, 0x4068 = 0, 0x406c = 0, 0x400c = (s & 0x89ffffff) | 0x30000000,
0x4010 = 0, 0x4014 = 0, 0x4018 = count - 1, 0x400c &= ~bit28, 0x400c = (s & ~bit26) | 0x60000000,
0x4008 = (s & ~0xf) | chmask, 0x4004 |= 1; then one read of exactly 2 x ratio x 0x11f0 bytes.

Live-equivalent variant (no OOS window): leave 0x1100/0x1108/0x11f0 as the horizontal block set them, 0x1010 bit31 = 0,
and read `count * (16 + 2*ratio*len)` bytes with an 8-word header per frame. Needs `len`.

### D. Next frame

Repeat A (it begins with the stop sequence). Two slots, slot 0 (first = 0) and slot 1 (first = max_frames), keep the previous batch
alive. OOS uses slot 0 only, which is simpler. Throughput note: at fast time bases read several frames per batch in one
`read()` (see "Batches of frames on the unit").

### Out of scope (not touched by A-D)

AFE (channel scale in the acquisition block), ADC SPI (0x1034), clocks (LMK/LMX), SPI flash, calibration files.
A-D only use 0x1000, 0x4004, 0x4008, 0x400c, 0x4010-0x4018, 0x4068, 0x406c, 0x4080 (+ the read-out's 0x1010, 0x1100,
0x1108, 0x11f0).

## Not yet verified on hardware

1. Whether the read-out's own 0x1100/0x1108/0x11f0 values affect the next recording. They are read-out window and TX size, and
   the live loop does not rewrite them per frame.
2. Exact 0x4034 bits 0-2, 8, 9, 12 and whether bits 6/7 are sticky until the status clear (the arm cycle never clears them).
3. 0x400c bit29 and bit26 meaning; 0x4064 (t2) role (auto re-trigger period?).

## Batches of frames on the unit

`oos-fpgad run --frames 100` (1 us/div, CH1, 12 500 points per frame, probe comp 1 kHz):

- The done flag 0x4080 bit 30 comes with the **first** frame (1.2 ms), not with the whole batch; the FSM keeps
  recording into the ring (0x4034 = 0x11d2) and 0x4010 reads back the last recorded frame. Playing all 100 frames right
  after done returned 3 real frames and 97 frames of old memory.
- `seq::acquire_batch` therefore waits after done until `0x4010 - first + 1` reaches n or `wait_ms` (30 ms) pass, then
  builds the read-out for exactly that count (type-4 play with 0x4018 = first + count - 1, one read of count frames):
  **31 frames in 30 ms** (the 1 kHz signal gives one trigger per ms), all different, trigger edge at points
  6137..6206 of every frame (pre-trigger 6250); the 775 000-byte read took 8.6 ms.
- So one batch costs ~10 ms plus the time the triggers need: about 800 records/s with the probe-comp signal instead
  of ~30 with single frames. `frames` is capped by `max_frames` = 7 340 032 / segment size.

## Frame grants when arming ahead

A long batch arms at most what the deposit workers admit (ADR 0088 decision 2), with the existing minimum of five
frames for the validity checks: what they draw in seven eighths of a screen step less the frames they have yet to
claim (a whole batch takes time besides its drawing: its fill, its read and the wait for its slowest drawer; a batch
that took longer than a step would leave steps without a new picture). A short
batch the workers take (two to four frames, at slow time bases or deep records) is admitted too and keeps its planned
count: it is funded as a long one, so the read-out buffer the workers take it in is there when it has been read. The
admission is a reservation of the read-out buffer the batch is lent in, funded before the batch is read: a fresh
batch before its arm, the successor armed ahead before its read. An already armed batch keeps its count and its
reservation through the wait and read-out. Its successor starts from the uncapped batch plan for the configured
settings and is admitted again immediately before prearm. Its grant does not subtract the frames the workers still
have to claim: its read is funded only when a reader place is free, so at that read the workers hold at most the
batch read before it, and with its own at most two grants are in flight. Both a larger and a smaller grant
therefore reach the next arm, without
changing the count or decoding settings of the batch just read, and the arm overlaps the drawing of the batch
before as it did. STOP disarms the successor and gives its reservation back; RUN and changed settings plan anew.
Where no batch is armed ahead for a record (live compression and a screen window of a deep record keep the ring for
the read again at STOP, or arming ahead is off), every batch is armed fresh after the one before was fed, in the
place of a successor armed ahead: its grant does not subtract the frames still to claim either, as its funding
before the arm takes a reader place under the same bound. Subtracting the batch fed just before it, still being
drawn, made every other batch short under live compression. Verified on the host against the simulated unit
(compression 4 and arming ahead off ask in place, a first fresh arm before a prearm does not); not yet verified on
hardware.

The read waits for the funding, drawing frames for the workers meanwhile, at most 200 ms (`ADMIT_WAIT_US`), as the
wait for a free buffer did before. When none comes, that pass reads nothing: a fresh batch is not armed, a batch
armed ahead stays armed for the next pass; the opportunity is counted as blocked, and the batch read last stays the
one a STOP reads again. The successor itself is not declined: with no backlog in its grant, the workers admit at
least the minimum of five. New settings or a STOP end the wait at once, as before.

The funding of a batch takes, before its read, every place it needs or none: its read-out buffer with the readers,
the place of its newest record in the queue to the screen and, in the software Average, the places of its runs the
screen has not taken; an Average batch is no longer than those runs allow. A batch whose funding is refused is not
armed (fresh) or not read (armed ahead), as for a buffer. Verified on the host against the simulated unit; not yet
verified on hardware.

With each admission OOS also gives the workers the plan of the batch's source: how long one record lasts, all its points
at its sample rate (a fixed depth can last far longer than the screen), and how long the read of one record takes as
measured on the batches before it under the same settings (the play and DMA read after the fill, a record's share; 2 ms
a batch until one is measured), and the bytes of one record as read; the fill itself is not planned in, as it ends at
the batch's slot (see below); a fresh arm and an arm ahead alike take them from the configured record (with the LA and
an analog channel shown at half the nominal rate, `la::prep`). The first batch of a view whose drawing is of another
kind than the last measured (other channels, dots or lines, another acquisition mode, another picture size, the zoom
switched or its channels, time base or size changed) arms the minimum of five frames; a view of the same kind is granted
from the last cost scaled by the bytes of a record. Not yet verified on hardware. The workers apply the source plan to
the frames they grant, not the ones planned, and freeze the screen step the batch is meant for from it; the frame count
is not changed by it. When a batch has been read, OOS marks its source complete in the workers' record of it, without a
register access, and seals the records the read delivered: the places armed that no record filled are given back to the
workers' admission at once and counted nowhere, before the next batch is armed ahead, so its admission does not count
them. A batch the workers take goes to them whole: none of its records goes to the screen's queue but its newest, so the
screen never draws part of a batch on its own. The workers draw that newest record with its batch in every view they
draw (not the software Average, whose newest record the screen blends into the average); the copy in the queue, or the
newest frame's raw read where live compression or the deep window reads one, is the record for the screen's measurements
and other readers; the screen draws it only as the stand-in for its batch, in a step whose merge brings no batch while
the workers still draw it (minimum persistence, one channel shown; draw-pipeline plan, step 3c). Before that, a step
whose merge would bring nothing while a batch due in it is still drawn waits for that batch, asleep, within the step's
room and one flip at most, and shows it in that step. Verified on the host against the simulated unit (a batch of
compression 4: its newest in the workers' range, the raw read queued and marked); not yet verified on hardware. Every
such batch is funded before its read and so has a read-out buffer free to read the next one into; one read without
(workers without a ledger of their own) leaves the records it would have lent to them out, counted once under
`NoBuffer`, and its newest goes to the screen. Verified on the host against the simulated unit (ten armed, one read; a
short batch of two funded; a batch of twenty without a buffer); not yet verified on hardware. A batch with nothing for
the workers (every frame before its newest left out by the checks of frame 0 and frame 1, and its newest not drawn
inside the batch, as in a batch of two with frame 1 off the trigger point) is not handed to them: it keeps its read-out
buffer, its admission goes back unused, and its records are counted as they were. Verified on the host against the
simulated unit (two of ten read, both off the trigger point); not yet verified on hardware. This is a plan, not a
measurement: the arm, the read and a slower trigger come on top. Not yet verified on hardware.

The wait for further records after the first is planned against the screen step a batch is meant for (the locked
cadence, #998): its admission froze a target step, at least the step after the one the batch before was meant for, so
every step is meant for one batch (or for K, each a K-th of a step apart, where one batch's records are bound by the
read; below), and the deadline of its source, the step's start less the drawing's lead (smoothed from batch to batch).
OOS takes that deadline once, on the acquisition thread's own clock, when the acquisition is called, and plans the fill
when the first record is there (`seq::acquire_batch_planned`, `plan::planned_fill`): the time left to the deadline less
the read of the records in the ring as measured (`plan::ReadCost`: a record's share of the reads of the same settings,
from the end of the fill to the end of the read-out, the mean and twice the mean deviation), taken off as the records
come (`seq::Fill::end_us`), at least 4 ms, the deadline at most 50 ms after the first record, or one screen step where a
step is longer (a panel below some 60 Hz), so that a batch aimed a step ahead takes at least that step and the aim of
one step a batch does not run ahead of the steps. A read is as long as its records: raw, their bytes over the C2H
stream; compressed, the play of every sample, so that a batch of some hundred compressed 70 k records at 5 us/div reads
for longer than a 30.8 ms step (assumed from the unit's Dots Auto: 110 records a batch at 16.5 batches a second with the
25 ms fill, not measured alone). A read planned as the last batch's, whatever the records the fill then gathers, aimed
such batches two steps ahead and gave pictures of 66 to 264 records at 13.8 a second (DHO924S, 2026-12-08). The fill is
held to that time also when the ring holds every frame armed sooner, so the read-out starts at the same place in every
step (the batch's slot) and the batch holds the records of one step's time, fewer than armed where the ring is full. A
first record that comes late shortens the fill; the read keeps its slot. Without a target (no admission, no published
step clock) or where one record lasts 25 ms or more, the rule as before: 25 ms after the first record, none for such a
record, not held.
With `acq.flow` (ADR 0121; on by default since ADR 0122, `acq.flow = off` the way back), where the lock is on and the
read bounds a batch (the workers grant, and its plan allows, more records than the read leaves room for in a step),
the fill is planned the same way but not held: a ring that holds every record armed ends it, and the batch arms what
its way, fill and read take in fifteen sixteenths of a step, so batches read back to back end in every step; the next
batch is armed right after the read (batches of the live compression too in the Auto sweep, the periodic raw read of
the newest frame taken first), and each is aimed at the step its own read makes, a quarter of a step to spare, two at
times at one step. No new register write: the arm, the frame count and the read-out are those of arming ahead. A STOP
with a batch of the live compression armed ahead reads that batch first and holds after it; a STOP published with new
settings in the same pass disarms it instead, and the record before loses its ring (no raw final frame, no view read
again after that STOP). Verified on the unit (DHO924S, 2026-12-11, `bench/gate.py`, three runs a view; the build of
the pull request's head before the review, off and on in one session 10:26-10:31): 4 ch 10 us/div 894 to 895 records a
second against 761 to 765 off, 1 ch 10 us/div 1,625 to 1,633 against 1,569 to 1,576 and 1 ch 100 us/div 480 to 482
against 443 to 446 (the same build, sessions of 09:25-09:55), 4 ch 1 us/div unchanged (the workers bound it), no late
picture where there was none off. These rates are of the Auto sweep (`bench/gate.py`'s default). In the Normal sweep
no batch of the live compression is armed ahead; there only single 15 s windows are measured (the last head of ADR
0121's pull request, 2026-12-11 19:20, over WLAN): 4 ch 10 us/div 850 records a second against 757 off, 1 ch 1 us/div
8,480 against 8,316, late 0 both.
The rule's fill (not a held one) ends early where no further record can complete in what is left of it
(`seq::Fill::can_come`). **Assumed, not measured alone:** two frames of a batch are at least one record apart, since
the FPGA fills the pre-trigger samples of each again whatever the trigger rate (it fits the records a second of this
tree and of the fork's release v0.2.2 at 100 us/div and 1 ms/div). The frame after the `n` in the ring is then due `n`
records after the first one was complete. When the first record was waited for, that is the fill's start. A batch armed
ahead and read late, whose first record was there at once, counts from the earliest it could have been complete (a
record after the arm), so the records that came meanwhile do not end the fill before the next one that is due in it. A
frame due within 1 ms of the fill's end is still waited for. At 1 ms/div and 100 k points (a record of 16 ms) the second
record is in the ring 16 ms after the first and a third is due at 32 ms, so the wait to 25 ms was dead time of every
batch: some 41 ms and the read for two records, 46 a second, where 32 ms and the read make 58 (arithmetic from the 46 a
second measured on the unit, with a read and arm of 2.5 ms a batch; **not yet verified on hardware**). Records of 12.5
to 25 ms gain the wait past their last possible record, records of 8 ms at most 1 ms; short records (1 ch 5 ns/div:
nanoseconds a record, or any record whose frames fill the ring) are not affected, the bound is never reached.
While a held fill runs the acquisition thread draws frames of the batch before for the workers, one at
a look at the ring and only while one (at the workers' measured cost) fits the time left of the fill, and hands on what
it drew as soon as none fits, so the read keeps its slot and the batch before is not held open through this one's read
(`plan::helps`); it hands on what it drew while it waited for their funding before the read. The admission counts that
drawing in a locked grant: the thread's time for a batch's fill and read in a step, as the batches before took it (at
most the step, less twice the least fill), less the read of the records granted (`Ask::help_ns`, `ledger::ceiling`). In
the cadence model 1 ch 5 ns/div reads 487 records a step against 403 without it; views bound by their read keep the
workers' grant; not yet verified on hardware. Verified on the host against the simulated unit on its own clock (ten
granted, a trigger every 5 ms, the first 4.3 ms after the call: the read-out the planned read before a deadline 40 ms
after the call, beyond the rule's 25 ms; five granted at a trigger every millisecond, held to a deadline 20 ms after the
call; a deadline already past: 4 ms of records), and in a model of the unit's view (`cadence_tests.rs`: one read a step,
records a picture with a relative SD of 1.6 %, against 1.6 reads a step and 10 % with the fill before; Dots Auto with a
read of 1 ms and 0.28 ms a record: one read a step, 54 records a picture with an SD under 1 %); not yet verified on
hardware with the read a record. Where the grant bounds the batch (the ring full long before the slot) the lock reads
one grant a step: with seven eighths of the workers' step granted, Dots On at the reference view 26 records, 844 a
second on the DHO924S against 1,194 with the fill before (2026-12-08). A batch aimed at a step of its own is therefore
granted the workers' whole step (`ledger::LOCKED_SHARE`; its fill and read run while the batch before is drawn), and its
read ends an eighth of a step before the workers' deadline (`ledger::way_ns`: the intake, which that deadline does not
plan, and the drawing's scatter). In the cadence model: Dots On 28 a step (the 4 MB read), a view the workers bound 14 %
more records, none late; not yet verified on hardware. Where one batch's records are bound by the 4 MB read (Dots On at the reference view: 26 a batch, 844 a second locked on
the DHO924S against 1,194 unlocked; 1 ch 1 us/div 140 a batch, 4,541 against 5,923 to 6,763), one batch a step reads
fewer than main. The settings are therefore cut once, after eight clean held reads (`ReadCost::split`): K batches a
step a K-th of a step apart (`Ask::per_step`, `Ledger::step_for`), shown together or not at all (`drawpipe/later.rs`),
each of R records: those whose read at the mean read, and whose way after the read before (to the ring's start, its
fill and the read; the HAL tells the frames in the ring at each look of a held fill), fit a K-th of the step with a
thirty-second to spare, at most a K-th of what the workers grant a step; K above one only where it carries an eighth
more. Once cut, a locked batch may arm up to the frame ring and 1000 per ratio (`plan::lifted`), read in parts of
`bus::MAX_READ` as one large frame. R only moves down: by a short grant, or by four reads a quarter of a step past their
slot within the first 32 reads after the cut; later the cut stands, so the pictures of a settled view keep their count.
A cut batch keeps its count: its fill waits past its slot until the ring holds R (`seq::Fill::full_us`, at most the
longest fill after the first record), and such a read is measured like every other, its fill's end from the looks at
the ring past the slot (`seq::Fill::LOOK_US`). Its picture is shown one step after the step its read is aimed at
(`plan::HELD_STEPS`: the source planned a step longer, the read a step before the workers' deadline): 30.8 ms more
latency, and a read or a drawing late by less than a step still makes its picture. In a model of the unit with the read
and drawing scatter fitted to `f6d54bbd3`, cad8 and main: every picture the same records, late at most 0.3 %; the
reference view Dots On 33 a picture (12 % below main), Dots Auto 53 (7 % below), 1 ch 1 us/div Auto 196 (5.8 % below)
and Dots 171 (6.2 % below); without the held step 13 to 17 % of the steps late. Not yet verified on hardware. Records of 25 ms or more are not aimed at a step:
their fill is the rule's, never held, so their read is never measured for a slot.

No new hardware operation: the 0x4018 frame count and the read-out range follow the admitted count as before.
Verified on the host against the simulated unit (ADR 0053), including the frame count written to 0x4018, the
read-out range, no write while a batch is unfunded, a prearm on every pass while the workers draw the batch before,
and the raw read again at STOP after an unfunded pass. Verified on the unit, 2026-12-07: arm and fill overlap the
drawing again, records a second at the level before the admission in the dense CH1 views and with four channels at
1 us/div, the raw read again at STOP under load, and no growth of the records left out for want of a buffer while
the screen lags. Not yet verified on hardware: a STOP inside the funding wait (not observable on the unit) and a
pass that reads nothing after the 200 ms wait.

## Write spacing of the batch sequences

Verified on the unit (DHO924S, 2026-11-25: device-test of acquisition, deep record and register sequences, 21 pass; 1 to
4 channels at 5 to 200 ns/div). OOS waits `Bar1::gap_us` (10 us, a sleep that lasts longer on the unit) after every BAR1
write; the read-out verified in "Second frame under OOS" (`adc-spu-init.md`) ran that way. The sequences of the batch
loop run without it and wait once after each group of writes instead, before the next register read, before the C2H read
and at the end of the sequence (`bus::Grouped`, `seq::acquire_batch_on`):

| sequence | writes | waits before | waits now |
|---|---|---|---|
| batch: arm (table A) and type-4 read-out of its frames | 29 + 46 | 75 | 2 (before the done poll, before the read-out's peek) |
| prearm (the arm alone) | 29 | 29 | 1 |
| disarm (the stop sequence) | 17 | 17 | 1 |
| raw read of the newest frame again | 46 | 46 | 1 |
| LA read | 39 | 39 | 2 (before the stream read, after the restore) |

Nothing in this page asks for a wait between two writes of these sequences: the pulses (0x1000 bit0, the TX reset, the
0x4080 info clear, the 0x4004 set_stop triples) are a set and a clear of a register, and the waits it names are polls
of 0x4034 and 0x4080, which stay. The order and the values of the writes are the same (host test
`batch_sequences_settle_once_after_each_group_of_their_writes`, register sequences of `tools/compare-base.sh`). The
configuration, the start, the AFE, ADC and PLL buses, the calibration, roll and scan, segmented records and the
generator keep the wait after every write. The host model (`sim`) still counts 10 us for every write.

To check on the unit: the batches of `oos-fpgad run --frames 30 --execute` give the same frames as before, and the time
between its log lines `read-out: ...` and the peek after it (`0x4034 = ..., 0x4080 = ...`) is the read-out's writes,
46 waits before; at a fast time base with many triggers the hardware frames a second (the change of `hw frames` in
`:SYSTem:STATe?` over a few seconds) are compared with the build before.

## Frames 0 and 1 of a batch (issue #5)

Verified on the unit (DHO924S, 2026-11-16): the built-in generator gives a 1 kHz square of 2 Vpp on CH1, at 10 us/div
and 1 kpts (6.25 MSa/s). The trigger is an edge on CH1, rising at 0 V, in Normal sweep. The headers were logged with
`OOS_FRAME_HEADER=off`, which logs only the frames without an edge within 20 samples of `pre`, plus a count every
10,000 frames. Word 4 of the frame header is the frame's number in its batch.

- **Frame 0** is a frame the FPGA recorded before the arm (issue #5, mj1911's runs R1 to R5). oos-ui leaves it out of
  every batch of more than one frame; `acq.frame0 = keep` in system.conf keeps it.
  - Exception for small batches (issue #220): in a batch of up to four frames (`hw::plan`,
    `FRAME0_CHECK_MAX_FRAMES`), frame 0 is decoded and given the same edge check as frame 1 (below), and kept when
    that check finds frame 0's own edge at the trigger point. A frame 1 off the trigger point still takes frame 0 with
    it. At 1 ms/div with 100 kpts a batch holds frame 0 and one more, so leaving it out halved the records in the
    picture (unit 2026-11-18: 18 of 37 a second with 1 channel, 14 of 27 with 4). The damaged frames 0 of issue #5
    were found by this criterion (no edge near the trigger point); one joined with older memory that still has its
    edge in place would pass, as for frame 1. Other trigger types, and longer batches, leave frame 0 out as before.
    Verified on the unit (DHO924S, 2026-11-18, 1 kHz sine of 2 Vpp, edge on CH1 at 0 V): at 1 ms/div 206 to 215 of 222
    records reached the picture with 1 channel and all with 4 (two runs), and 15 s of infinite persistence (about 450
    records each) showed no trace off the trigger point; 10 us/div kept its 29 screens a second.
  - The batch path (then chosen with `acq.pipeline = batch`) used to hand it to the deposit workers.
  - With batches on, 1 of 7,075 logged frames was off the trigger, and that one was frame 0.
  - **Opt-in, `acq.read_lead = on` in system.conf (or `OOS_READ_LEAD=1`), off by default (ADR 0010).** A long batch
    (more than `FRAME0_CHECK_MAX_FRAMES` = 4 frames, `seq::UNREAD_OVER`) leaves frames 0 and 1 out unseen, so its
    read-out then does not play them either: the type-4 play starts at frame 2 (`0x4010` and `0x4014` = 2, `0x4018` =
    count - 1, `seq::unread_lead`, `Settings::lead_unread`), and the read holds count - 2 frames. The same write of
    those registers reads a stored frame again (STOP, the raw newest frame of the live compression) and the frames of a
    hardware segmented record, which ran on the unit; a play of several frames from a frame other than 0 in a live batch
    is **not yet verified on hardware**. Reason: the FPGA plays every sample of every frame and the link carries it,
    which at 4 ch 10 us/div under the live compression (k 7, some 0.96 ms a frame played, DHO924S 2026-12-10) is 1.9 ms
    of the 30.8 ms step for two frames nobody uses; 65 of the 767 records a second acquired there were those two, one
    batch of 23.6 a step. The frames are still acquired and counted left out (`Filtered`), and numbered as before. Not
    with the hardware average (its average sits on the play side), play-last, a frame header, the LA, or the mask and
    zone unit; batches of up to four frames are read whole for their edge checks.
  - **Once the settings stand, frames 0 and 1 of a batch of up to 128 frames are checked, not left out unseen** (on by
    default since 2026-12-10, ADR 0118, `hw::plan::STEADY_MOST`; `acq.frame0 = steady`, the opt-in of #1120, checks them
    in a batch of any size, `acq.frame0 = drop` in none, the way back). Above 128 frames the two are under 1.6 % of a
    batch and a longer batch reads as with `drop` (1 ch 5 and 50 ns/div, 2 ch 1 us/div: some 265 frames a batch on the
    DHO924S, where repeated sessions scattered +-10 % with nothing to gain). Once the batch before was read whole under
    the same stamp and settings (the frame count aside), with no configuration and no stop of an armed range since, a
    long batch is judged as a short one (`hw::plan::judged_as`): frames 0 and 1 get the edge checks below and are kept
    where the edge is at the trigger point. The first batch after a change of settings, a new stamp (a RUN after a
    STOP), a configuration (also of the same settings: the self-calibration, a recovery), a stop of an armed range (a
    job of the generator or of a measurement between two batches, a failed prearm) or a failed read keeps the rule
    above, and so does every batch whose trigger the check cannot judge (another trigger type, AC or LF reject
    coupling), whose record is longer than the check decodes (100 k points read), SINGLE, the hardware average and the
    mask or zone unit. `acq.read_lead` acts only with `acq.frame0 = drop`, as the frames a batch records are known only
    after its fill. The fork yottabytesolutions/oos (release v0.2.2) keeps frames 0 and 1 this way by default once its
    settings stand.
    **Verified on the unit** (DHO924S, 2026-12-10, RAM builds, perf configuration, Display Auto, the generator's 100 kHz
    square on CH1; records used a second, three windows of 11 s each). The default (a build of 632a7ede0; the heads
    after it change documentation, tests and comments only) against `acq.frame0 = drop` on the same build: 1 ch 100
    us/div 442-445 against 388-389 (the fork's release 451), 4 ch 10 us/div 756-759 against 701-708 (887), 1 ch 10
    us/div 1,561-1,571 against 1,524-1,530 (1,582), 4 ch 1 us/div 4,519-4,531 against 4,453-4,550; records left out a
    second 0 against 45 to 84 in these views, late pictures 0 to 0.5 % either way. Views whose batches are longer than
    128 frames leave out frames 0 and 1 of every batch as before (some 110 a second at 1 ch 5 ns/div). Stray frames: 60
    s of infinite persistence each at 4 ch 10 us/div and 1 ch 100 us/div with the checks (builds of #1120, e533350d9 and
    ba27d483a, `acq.frame0 = steady`): no frame left out by the checks, no trace off the edges of the signal's grid; a
    100 kHz square cannot show the step of 2026-11-19, though. That set-up (1 kpts, 10 us/div, Normal, infinite
    persistence): (a) the 1 kHz square of 0 to 3.3 V with the edge at 1.65 V, the checks on every batch (ba27d483a,
    armed ahead, as a record of 1 kpts is not compressed), 6 minutes, 351,047 records; (b) the 1 kHz square of 2 Vpp
    around 0 V with the edge rising at 0 V as on 2026-11-16 and 11-19, the default with `acq.prearm = off`, so armed
    after the read as the compressed views are (the build of 632a7ede0), 6 minutes, 350,109 records; (c) the control of
    (b) with `acq.frame0 = keep` (frame 0 unchecked), 3 minutes, 176,646 records. In all three no frame was left out by
    the checks and the screen at the start, the middle and the end showed one clean step at the trigger point, nothing
    at -38 us or elsewhere. The step of 2026-11-19 did not reproduce on this build, not even with `keep`: so these runs
    show no stray trace with the checks, but not that the checks would catch one. The risk stays the one frames 0 and 1
    have (above and below): frame 0 joined with older memory, and a pre-trigger part of older memory in frame 1 behind
    an edge at the trigger point, pass the edge check. With other signals, depths and models that is **not yet verified
    on hardware**.
- **Frame 1**, the first trigger after the arm, now and then holds a piece of older memory.
  - Without frame 0, every frame found off the trigger was frame 1: 27 of 330,000 frames (about 12,700 batches). With
    the trigger point 60 us to the right (pre 125 instead of 500), it was 61 of 350,000.
  - Such a frame 1 has its rising edge about 90 samples before the trigger point (at both pre values), or none at
    all.
  - The cause is not known. It is not the pre-trigger fill: a shorter pre gave more of them, not fewer.
- oos-ui checks frame 1 when the trigger is an edge on a channel with DC or HF reject coupling: frame 1 is left out
  when it has no crossing of the level in the trigger's direction within 32 samples of `pre`, with a hysteresis of
  0.2 div (`hw::frame1_off_trigger`).
  - In batch mode frame 1 is decoded once more for this check, for records up to 100 k points.
  - Other trigger types keep their frame 1, since they cannot be checked this way.
  - The log line `frame 1 of a batch without its edge at the trigger point, left out` counts these (logged at 1, 2,
    4, 8, ... frames).
  - A slow edge crosses the level far from `pre`: the comparator does not fire exactly at the level. Verified on the
    unit (DHO924S, 2026-11-25, the generator's sine of 2 Vpp on CH1, 0.5 V/div, edge rising at 0 V): a 50 Hz sine at
    1 ms/div was at about −50 mV at the trigger point (a tenth of a division) and crossed the level 100 to 800 samples
    after it, at 6.25 MSa/s. With the 32-sample window every batch of two at 0.5 and 1 ms/div was left out: 0.2
    records a second of 33 taken (50 Hz), 0.4 of 35 (250 Hz), while a square of 250 Hz kept all 35. A crossing up to
    16,384 samples away therefore counts too when the signal stays within 1.5 times the hysteresis of the level from
    the trigger point to it (`hw::plan::edge_check`); the frames of issue #5 have a full step there. With that, at
    1 ms/div 33 to 34 of 35 records a second reached the picture at 250 Hz and 17 to 31 of 30 to 33 at 50 Hz (two
    runs each, Auto and Normal); the square and noise stayed as they were.
  - A slower slope still is not armed within those 16,384 samples: the signal takes longer than that to come up
    from the lower edge of the hysteresis band. Verified on the unit (DHO804, 2026-11-28, an external generator's
    5 Hz sine of 2 Vpp on CH1, 0.5 V/div, edge rising at 0 V, Auto, #656):
    - In Auto at 0.2 ms/div (31.25 MSa/s) and 0.5 ms/div (12.5 MSa/s), every batch held two frames: one of the auto
      timeout, at about −0.6 V, and the triggered one, about 20 mV below the level at the trigger point. The SCU
      status said triggered.
    - Both were left out: 10 frames a second taken, none drawn, and the state box said WAIT.
    - From 4.8 Hz down, and at 5.2 Hz and up, the batches held one frame, which is not checked. At 1 and 2 ms/div
      it did not show.

    Such a frame therefore counts when the whole 16,384 samples on each side of the trigger point stay within 1.5
    times the hysteresis of the level, and the mean of their last quarter lies past that of their first quarter in
    the trigger's direction by a fiftieth of that band (`hw::plan::slow_slope`). The crossing itself may lie past the
    span. With that, 4.9 to 5.1 Hz at 0.2 and 0.5 ms/div took 5 records a second (Triggered); the frame of the
    auto timeout, at about −0.6 V and outside the band, is still left out. A frame of the timeout that lies in the
    band and moves in the trigger's direction cannot be told from a triggered one and is kept; in Auto it is drawn as
    any frame of the timeout is (`drawpipe::refine_edge`). A frame of issue #5 has a full step in the span, the other
    slope moves the other way, and a flat signal does not move.
  - On the unit, every frame found was frame 1, and each was left out:
    - standard path (the frames path, removed since: ADR 0059): 22 in 270,000 frames;
    - batch path: 85 in 300,000 frames, none of them reaching a deposit worker.
- That check does not see every bad frame 1: one whose edge is at the trigger point can still hold older memory before
  it, drawn as a full-swing step about 38 us left of the trigger at 10 us/div.
  - Verified on the unit (DHO924S, 2026-11-19, the same square and trigger, 1 kpts, 10 us/div, batches of 26 to 32
    frames): with the check alone, 60 s of infinite persistence showed such steps (the high level from -50 to -33 us).
  - Two reporters counted none without frame 1: 0 in 4,000 batches (rdtsc, 0.1.13) and 0 in 134,174 (mj1911).
  - So in a batch of more than `FRAME0_CHECK_MAX_FRAMES` frames, oos-ui leaves frame 1 out unseen
    (`hw::plan::frame1_left_out_unseen`). That costs one frame of a long batch. A small batch keeps the edge check, so
    slow time bases keep their records (issue #220).
    The log line `frame 1 of a long batch, unseen, left out` counts these apart from the edge check's.
  - Verified on the unit with that rule: two runs of 60 s of infinite persistence showed no trace off the square.

## Reading a stored frame again (STOP)

After a batch has been read, any frame of it can be played and read again with the same type-4 read-out, as long as
nothing is armed in between: 0x4010 = 0x4014 = frame, 0x4018 = frame, with any read-out window or compression. OOS
does this in STOP for every new view (time base, delay): the newest frame of the last batch, as a window of every
sample when the view with a quarter screen on each side fits 625 k points (also far from the trigger), else the whole
record through the compression. Verified on the unit 2026-11-13: CH1, 10 M points at 1.25 GSa/s (8 ms), a 100 kHz
square; stopped at 100 ns/div, then 10 us/div, 1 ms/div (the whole record, -4..4 ms), 1 us/div and 1 us/div at a
delay of 3 ms (the edge at 3 ms at every sample). Any arm overwrites the ring from frame `first` on, so the stored
record is only good until the next RUN.

### Retained slots and STOP confirmation

Host policy, not yet verified on hardware: `hw::plan::Armed` owns the retained ring slot and the successor's
programmed write range. An armed successor can write every slot in that range before disarm. Every disarm, including
generator, DVM, levels and trim work, invalidates a retained slot in that range, regardless of DONE or the observed
fill count. A retained slot outside the range remains eligible for reread. A cancelled first-trigger wait disarms
before another hardware operation. Calibration invalidates the retained slot too.

The existing status definition above identifies 0x4034 bit 13 as STOPPED. After the stop writes, OOS checks that bit
for up to 30 ms on the acquisition clock. Failure is an unconfirmed stop; it cannot acknowledge the UI's final-frame
request. After three failed attempts, OOS reports the failure once, discards every retained ring slot and retries
through the full configuration path before any further acquisition work. Failed configurations keep this recovery
pending. While held, recovery reapplies the last applied settings, leaving edits pending until RUN. Only a confirmed
disarm or a successful recovery configuration clears the failure. These software policies are host-tested and not
yet verified on hardware.

The screen's STOP and the hardware's are kept apart (`board::policy::capture::Stop`). A STOP held by the screen is
`observed` when a stop pulse went out (the STOP's own, or the one of a trigger wait the STOP cut) and STOPPED was
seen, on the first poll or a retry; `unarmed` when nothing was armed, so no pulse went out and STOPPED was not polled;
`unconfirmed` when a pulse went out and STOPPED was not seen within the poll's bound. An unconfirmed STOP is logged
at its first failed poll (`STOP not confirmed: ...`), not only after the retries; a retry that sees STOPPED logs
`STOP observed after a retry`. A recovery that reconfigures ends the retries and acknowledges the STOP, which stays
`unconfirmed`, as STOPPED was never seen. Roll, scan and hardware segments are not tracked as armed, so a STOP there is
`unarmed`; so is a STOP that comes while a RUN still waits for the stopped run (nothing was armed since). The state
ends at the next RUN or SINGLE the thread takes, in every mode.
`:TRIGger:STATus?` answers `STOP` in all three, as the stock firmware does for the screen's run state;
`:SYSTem:STATe?` tells them apart (`acq stop running|observed|unarmed|unconfirmed`, [scpi.md](../scpi.md)). Host
policy, not yet verified on hardware.

While held, ordinary acquisition edits wait for RUN. DVM and level requests use the applied configuration before
any stopped-view reread. With no applied configuration after calibration, the held loop configures once. Automatic
ADC trim waits for RUN. These are software policies, covered by virtual-time tests.

RUN publishes settings, stamp, drawing view and hold under one shared lock. A changed stamp cancels a batch wait
even when settings are identical. Queue readers and background measurement keys reject older identities. Atomic
publication keeps software Average workers out until the requested initial count is filled; a changed view starts
that count over. Clear invalidates in-flight work immediately, including a final raw read already underway.

`Ui::stop.raw` retains the accepted capture independently of stopped-view windows. RAW export and full-record
measurements use it, and RUN restores it until a new eligible record arrives. A completed SINGLE gets a three-second
diagnostic deadline for UI takeover without a deadline for an absent trigger. Its queued record stays available and
it stays unarmed after the diagnostic. Every pass the screen holds ends the deadline, also one that only reads a view
again, so a hold released under the same press reports nothing. `:SYSTem:STATe?` shows the takeover as
`single takeover none|waiting|taken|missed`; a late hold keeps `missed`. A request that no longer shows the completed
SINGLE (a RUN, a SINGLE, or an edit that publishes a new stamp while held, such as CLEAR) ends the takeover and its
deadline, in every mode, so a STOP after `:SINGle;:RUN` is no takeover and a held edit leaves no `waiting` behind.
The automatic ADC core trim writes offsets, so it waits while a completed SINGLE's record is the one shown, as it does
in STOP, until the next RUN or SINGLE. These policies are host-tested, not yet verified on hardware.

## Memory depth beyond 50 M on the unit

`oos-fpgad run --depth D --tdiv 1e-2 --at A` (CH1, probe comp 1 kHz), 4000-point windows at the start, around the
trigger and at the end of the record:

| depth | rate | start | trigger | end |
|---|---|---|---|---|
| 125 M | 1.25 GSa/s | 21 117..21 531 (low) | 21 962..39 350 (edge) | 21 100..32 450 (next edge begins) |
| 100 M | 625 MSa/s | low | edge | next edge begins |
| 62.5 M | 625 MSa/s | high/edge | edge | next edge begins |

The end windows lie a whole number of signal periods after the trigger (50 ms / 80 ms) and show the beginning of the
next edge, so the end of the record is written by the acquisition, not old memory. (Run with the segment still capped at
7 864 320 bursts, see "Time axis of compressed reads by depth".) `hz::prep` accepts these depths. For the GUI, reading such records
completely (250 MB at 125 M) is not an option: the live path lets the FPGA compress to ~625 k points per frame (0x1170 compression k,
window memsel + 0x248, 0x11f0 = len; `horizontal-config.md`, `record-play.md` section 3.1).

## FPGA compression = min/max (peak) decimation

`oos-fpgad run --depth 1000000 --tdiv 2e-4 --all` (full, 1 M points, 2 MB) and the same with `--compress 4`
(`seq::Settings::compress`: 0x1170 = 0xc0000004, window = whole record, 0x11f0 = ceil(memsel / k) rounded up to 8 =
250 000; 500 kB), verified on the unit:

- rising edges full at 187 621 / 500 121 / 812 621, compressed at 46 903 / 125 029 / 203 155 (x4 = 187 612 /
  500 116 / 812 620): one compressed point per k samples, aligned with the record;
- around the trigger the compressed points alternate low/high (31 726, 31 967, 31 864, 32 157, ...): consecutive
  pairs are the minimum and maximum of a block, i.e. the FPGA does peak-detect decimation (noise of a flat part 127
  codes compressed vs 88 full: the envelope).

So the live path gives a min/max envelope at large depths. For OOS: read huge records for the screen with k so
that ceil(memsel / k) stays near 625 k points (2.5 M at k = 4 gives this value), draw the points as a polyline
(min-max pairs become vertical spans), and read uncompressed windows only for zoom / measurements on raw samples.
Not checked yet: the exact block size of one min/max pair (2k samples?) and the extra + k term in 0x1100 of the live set-up (OOS
writes memsel + 0x248, which works). Another project reports 2N samples per pair, the minimum and maximum taken over all
eight ADC cores together; not checked on the unit here.

### Time axis of compressed reads by depth

`oos-fpgad run --tdiv 1e-2 --depth D --all --compress ceil(D / 625 000)`, probe comp 1 kHz, period measured over all
edges of the 625 000 compressed points, segment capped at 7 864 320 bursts:

| depth | rate | k | frequency | k effective |
|---|---|---|---|---|
| 10 M | 62.5 MSa/s | 16 | 1000.000 Hz | 16.0000 |
| 50 M | 312.5 MSa/s | 80 | 1000.000 Hz | 80.0000 |
| 62.5 M | 625 MSa/s | 100 | 1000.000 Hz | 100.0000 |
| 100 M | 625 MSa/s | 160 | 1001.076 Hz | 160.1722 |
| 125 M | 1.25 GSa/s | 200 | 1000.864 Hz | 200.1728 |

Up to 62.5 M the compression is exact. The deviation at 100 M and 125 M is a **segment wrap, not compression**. The edges of
100 M / 125 M records are regular except for **one phase jump at a fixed point** (compressed point 133 481 at 100 M, 231 785 at
125 M, the same in every acquisition). With a memory size of 16 777 216 bursts the segment size 0x10e0 is capped at
(16 777 216 - 0x100000) / 2 = 7 864 320 bursts = **78 643 200 points**, so a deeper record wraps inside its segment and its first
L - 78 643 200 points are overwritten by later samples. Prediction: jump at (L - 78 643 200) / k = 133 480 / 231 784, size
period - (78 643 200 mod period) = 106 800 samples at both depths; measured 133 481 / 231 785 and ~106 800. The linear fit over all
edges spread this jump as "0.1 %".

With a memory size of 0x5000000 bursts (`hal::dho::hz::MEM_BURSTS`) the cap is 41 418 752 bursts: 100 M and 125 M get
0x10e0 = 0x1000000 (2^24 bursts = 167.8 M points). Verified on the unit: 100 M mean edge spacing 3906.253 compressed points
(expected 3906.25), 125 M 6250.000 (expected 6250), no jump. oos-ui offers 100M / 125M (1 channel). The frame-ring cap of the batch
path (`max_frames`) keeps the 16 777 216-burst memory size.

## C2H read rules found on the unit

1. **Frames are padded to 8 bytes in the stream.** A play-out of N frames of `b` bytes delivers N x roundup8(b)
   bytes. 10 MHz sine, batches of 4..6 frames at 1.25 GSa/s: 1250 points (100 ns/div) come at a stride of 1252 points,
   625 points (50 ns/div) at 628; at that stride the sine has the same phase in every frame (+-1 sample of trigger
   jitter), at the unpadded stride it walks by 2 / 3 samples a frame. 2500 points need no padding. If the padding is ignored,
   every later frame of a batch is shifted and the screen shows two traces and broken edges at <= 100 ns/div.
   `seq::frame_stride` / `read_len` / `unpad`: the read takes the padding, `unpad` drops it, so consumers still see
   `frame_bytes` per frame. Assumed, not measured: the rule for 2-channel frames (the words of all channels together rounded to
   8 bytes).
2. **The read buffer must not share cache lines with other heap data.** The RK3399's PCIe is not cache coherent and
   the XDMA driver maps the user pages for every read. With 2500-byte reads into a plain `Vec` at <= 100 ns/div the heap gets
   corrupted within seconds. `bus::DmaBuf` reads into a 4 KiB aligned region of whole pages of its own; the batch
   path keeps one across batches, `bus::read_dma` is a one-off of it. Every C2H read in OOS goes through it.
3. Remaining at <= 100 ns/div: the record is exactly one screen (memsel = 10 divisions), so after the software trigger
   moves the record by a few samples the last few points of the screen have no data (amplitude of the last eighth 4 %
   low at 100 ns/div). Fix (host-tested, not yet verified on hardware): at Auto depth below the live depth oos-ui
   asks for an eighth more memory (at least 64 points, a multiple of 8) at the same full rate (`board::dho::hw::screen_margin`),
   e.g. 1408 instead of 1250 points at 100 ns/div; `hz::prep` centres it on the trigger (pre 704). 1408 points are
   2816 bytes, so a one-channel frame needs no stream padding either. Rare single frames
   with a small wiggle on a peak are still visible with persistence; not explained yet.
