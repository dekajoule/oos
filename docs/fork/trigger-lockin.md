# Trigger lock-in (2026-11-13)

User report: a square wave took long to capture, and a noisy 5 V signal hardly locked in, where the stock firmware
locks in fast. This covers the hardware trigger set-up, autoset, the software edge refinement, and where the time
goes. Code at `dho804` 1a4a8ec. Measurements on the unit with the 1 kHz, 300 mVpp probe-comp square on CH1, over SCPI.
Settings were restored after each test.

## Summary

The hardware trigger is not the problem. OOS writes the same TPU register image as the stock system for the same
settings, and on a clean signal it triggers within 0.24 s of a level change with every frame on the edge. The
slowness and the failed lock-in come from autoset and from the software trigger:

1. Autoset takes 2.5 to 5.4 s. Most of it is two stages at 20 ms/div that run on the auto-trigger timeout.
2. Autoset without a clean period restores the whole old set-up. A noisy or irregular 5 V signal then gets no
   scale, offset or level at all.
3. The software comparator uses a narrower, centred band than the hardware. When the hardware does not trigger,
   it still finds "edges" in noise, re-aligns the forced frames to them and reports Trig'd.

## Hardware trigger: OOS against stock

| Item | OOS | Stock | Source |
|---|---|---|---|
| Level code | trunc(v x 7500 / scale / g + 32768), clamped 1..0xfffe | same | `hal/src/dho/tpu.rs` `code`, trigger.md 2.3 |
| Two thresholds | A = code(v) / code(v-h), B = code(v+h) / code(v); rising arms below v-h, fires at v | same | `tpu.rs` `level` |
| Hysteresis | 0.3 div, noise reject 0.7 div; table above 1 div at <= 2 mV/div; scale at the BNC | same | `tpu.rs` `noise_hysteresis`, `seq.rs:292` |
| Coupling | 0x208c code + 0x205c bit12, offset left out for AC and LF reject | same | `tpu.rs` `edge_coupled`, trigger.md 2.5 |
| Holdoff | 8 ns default, 6.4 ns ticks | same | trigger.md 2.6 |
| Auto timeout | t1 = clamp(20 x t/div, 10 ms, 500 ms), t2 = max(holdoff, clamp(10 x t/div, 100 ms, 250 ms)) | same | `hal/src/dho/scu.rs` `auto_trigger` |
| Bandwidth | Auto by default (AFE filter follows the sample rate) | same default | `model.rs` `BW_AUTO` |

Hysteresis is already proportional to V/div, noise reject exists, HF/LF reject exist. None of these needs to change
to match stock.

Measured, level moved off the signal for 1 s and back, NORMAL frames counted by `:SYSTem:STATe?` `edges`
(at pre / other direction / further / none):

| t/div | BW | Trig'd after | Frames in 3 s |
|---|---|---|---|
| 5 us | Auto | 0.23 s | 1605 / 0 / 0 / 0 |
| 5 us | Full | 0.24 s | 1604 / 0 / 0 / 0 |
| 500 us | Auto | 0.24 s | 140 / 0 / 0 / 0 |
| 500 us | Full | 0.24 s | 142 / 0 / 0 / 0 |

The 0.24 s includes the SCPI round trips.

## Autoset

`ui/src/ui/autoset.rs`. Stages: Wide (1 V/div, 20 ms/div, Peak), Fit (same time base, new scale), then Search over
20 ns, 2 us, 200 us, 2 ms, 20 ms/div until `wave::periodic` finds a period with 70 % of the height. Each stage waits
for the first record of its time base, then 3 more records and at least 0.3 s, or gives up after 3 s.

Measured, 3 runs each (`:AUToscale`, poll `:AUToscale?`):

| Run | Total | 20 ms/div stages | Search |
|---|---|---|---|
| 1 | 5.35 s | 3.7 s | 1.6 s |
| 2 | 2.5 s | 1.2 s | 1.2 s |
| 3 | 4.9 s | 3.7 s | 1.2 s |

The result also varies: 50 mV/div in one run, 100 mV/div in the next, for the same signal.

### Why the 20 ms/div stages are slow

Wide sets 1 V/div and offset 0 but keeps the old trigger level. The rising comparator arms only below level - 0.3 div,
here 0.148 - 0.3 = -0.15 V, and the signal never goes there. So every record waits the auto timeout t1 = 400 ms.
Records per second at 20 ms/div, Peak:

| Set-up | Records/s |
|---|---|
| 1 V/div, level 0.148 V (Wide as it runs) | 1.71 |
| 1 V/div, level 0.6 V (above the signal) | 1.93 |
| 0.1 V/div, level 0.15 V (triggers) | 4.35 |

Four to five records at 0.5 s each hit the 3 s give-up. Fit also keeps the old level until it ends. The level is
only set at the end of Fit. For a 5 V signal at 1 V/div with a level near either rail, or outside 0..5 V, both stages
run on the timeout: about 6 s before Search starts.

### Why a noisy signal gets nothing

`auto_end` restores the full old model when no channel has a period. `periodic` needs 3 rises with gaps within
1.3x of each other, on a threshold of mid +- 20 % of min..max. Glitches, ringing or an irregular signal fail that at
every time base. The user then waits up to about 8 s and the screen goes back to how it was. Whether stock keeps
the scale and level for a signal it cannot time is not verified.

The comparison with Rigol's autoset is by behaviour only.

## Software trigger refinement

`drawpipe::draw_frame` re-aligns every frame to the edge of the set slope nearest the hardware point `pre`, up to half
a screen away, on the signal smoothed to one column (`fastdraw::edge_smooth`). The fork's `trignear::edge_smooth_near`
only narrows the search first. `near_first_equals_the_wide_search` checks it returns the same edge on a noisy corpus,
so the fork change cannot make lock-in worse.

The comparator itself differs from the hardware:

| | Hardware (rising) | Software (`oos_dsp::edges`) |
|---|---|---|
| Arm | below level - h | below level - h/2 |
| Fire | crossing level | above level + h/2, time = last level crossing |
| h | 0.3 div (0.7 noise reject) | same h, centred |

Consequence, measured at 1 V/div, level 0.148 V: the hardware never triggers (records at the timeout rate), yet
`:TRIGger:STATus?` says TD. The status comes from the software result. With a level close to a rail on a noisy
signal, the software finds noise crossings that the hardware ignores, places each forced frame on a different one,
and the screen shows a moving picture labelled Trig'd. The user sees "cannot lock in" with no hint that the level is
wrong.

## Where the time goes, connect to stable picture

- Manual, level already inside the signal: under 0.25 s (hardware arm + one frame).
- Manual, level not inside the signal (the default 0 V on a 0..5 V signal is on the low rail): never. Auto mode
  free-runs on t1 and the software alignment hides it. The stock hardware does the same for the same level; its
  status display in that case is not checked.
- Level 50 % (level knob push, `Ui::level_50`): one record later. It uses min/max, so a spike moves the level.
- AUTO key: 2.5 to 6 s, or about 8 s ending in a restore.

## Fixes, by effect

The user's "locking in" means autoset (team-lead, 2026-11-13). Autoset fixes 1, 2, 3 and 6 come first. The user saw
about 5 s on the probe-comp output, which matches the measured 2.5 to 5.4 s. The probe-comp output on this unit
measures 314 mVpp at 1 kHz with a 1x probe setting, not 3 V.

| # | Fix | Effect | Effort |
|---|---|---|---|
| 1 | Autoset: set the trigger level to 0 V (Wide) and to the Wide mid-level before Fit; or pulse Force (0x205c bit5) per record in Wide and Fit | 20 ms/div stages 3.7 s -> about 1.2 s | small |
| 2 | Autoset: merge Wide and Fit when Wide does not clip (12-bit ADC resolves 0.4 div), settle on 1 record after the first fitting one | another 0.5 to 1 s | small |
| 3 | Autoset: without a period keep scale, offset and 50 % level (top/base) for channels with a signal, time base 1 ms/div, toast "no period" | noisy 5 V gets a usable picture instead of a restore | small |
| 4 | Software comparator as the hardware: rising arms below level - h and fires at level; falling mirrored. Update `near_only` band and its tests | no false Trig'd, no random re-alignment of forced frames | medium |
| 5 | Status from the hardware: 0x4034 bit6/bit7 (triggered/auto) of the last acquisition, not the software find | Auto shows when the level is wrong | small to medium |
| 6 | Autoset Search: read the FPGA counter (`hal/src/dho/counter.rs`, gate 20 to 50 ms) at the new level and pick the time base from the frequency; keep `periodic` as a check | Search 1.2 to 2 s -> about 0.2 s | medium |
| 7 | `level_50`: use `Stats.top`/`base` where the histogram is valid, min/max otherwise | level stays mid-swing on spiky signals | trivial |
| 8 | Optional: autoset turns on noise reject when the record noise (std on the flat parts) exceeds 0.3 div | fewer double triggers on ringing | small |

Not needed: Rigol-style hysteresis scaling (already identical), a different auto timeout (already identical), new
HF/LF reject defaults (stock defaults to DC as OOS does).

## Flicker after autoset

The user sees the trace flicker once autoset has settled. Measured at 500 us/div, 100 mV/div, Auto sweep, batch
pipeline, persistence Min (the default, `Model::persist` = 0; not set in system.conf):

- Trigger alignment is stable. `edges` over 2 s: 107 / 0 / 0 / 0 (all frames on the edge at `pre`). Successive
  screenshots show the edges at the same columns. No untriggered frames in steady state. The 599 "further" and 316
  "none" counts in the totals date from the autoset stages.
- Trace brightness is not stable. Bright trace pixels (R, G > 120) per screenshot over 12 + 20 captures: 887 to 6027.
  Some screenshots repeat because the UI ran at 19 to 30 fps during the captures.

Cause: with persistence Min, `Ui::step` replaces the picture with the frames merged since the last refresh
(`drawpipe::merge`, `clear_pending`). At 1 kHz and 500 us/div about 47 frames/s arrive in batches, against 20 to 30
screen refreshes, so one refresh holds 1 frame and the next 3 or more. Intensity is graded against `vmax`, which follows
a higher maximum at once and a lower one at 1/8 per refresh (`follow` in `ui.rs`). A refresh with fewer frames than
the one before is drawn dim against the old maximum. The picture pumps at the batch rate. At short time bases
(hundreds of frames per refresh) the relative variation is small, so this shows mostly at slow time bases and with
trigger-limited signals such as the 1 kHz probe-comp output.

Fixes:

| # | Fix | Effort |
|---|---|---|
| F1 | Persistence Min: grade against the frame count of the picture (counts / frames merged), or let `vmax` follow downwards at once when the picture was replaced | small |
| F2 | Persistence Min: replace on a fixed window (for example 50 ms, at least one batch) rather than per refresh, so every picture holds a similar number of frames | small |

Stock behaviour for comparison was not measured. The frames path (`acq.pipeline = frames` then) is removed (ADR 0059).

## Trigger status from the hardware (FPGA use)

0x4034 bits 6 and 7 (assumed from the register behaviour, then seen on the unit, below):

- Bit 6 is set when the trigger unit (TPU) fires into the acquisition state machine; bit 7 when the state machine
  accepts a trigger while waiting (bit 4 of 0x4034), from the TPU, the auto-trigger timeout (0x4060, 0x4064 with the
  auto enable 0x4020) or another source.
- Both are sticky until a status clear: 0x4034 written with bits 31:30 set, then with them clear.
- So bit 6 = the TPU fired, bit 7 = a trigger was accepted, both sticky until a status clear. Forced by the
  auto timeout = bit 7 without bit 6. The stock priority (bit 6 first, acquisition-start.md section 2) agrees.
  The assumed names there (bit 6 = AUTO, bit 7 = TD) are the wrong way round.
- On the unit (running build, never cleared): 0x11d2 with the level above the signal, 0x11c2 and others while
  triggering. Bits 6 and 7 set in both: sticky, as traced.

Implementation: `trig.hw_status = on` in system.conf (or OOS_TRIG_HW_STATUS=1). After every batch the
acquisition thread reads 0x4034, writes the stock clear (`scu::clear_status`: the read value with bits 31:30
set, then clear) before the next arm, and reports TPU fired / forced only / nothing. The UI shows Trig'd or
Auto from it whenever frames came. Off by default: the status then comes from the software refinement (fix 4).
The status is published with the mask and zone units' readings of the same batch and the stamp of the settings the
batch was read under. While that stamp is not the UI's current one, the UI takes neither the lamp (it falls back to
the software refinement's status) nor the zone reading. The mask unit's counters are cumulative across a settings
change (they clear only on a new start, slot or clear request, `hwmask.md`), so the UI takes such a mask reading as the
baseline for the next one but lets it stop nothing, so a failure counted in a batch of the old settings is already in
the baseline and is not new against it. This holds only if the UI sees a reading of the old stamp: it polls once per
screen step (about 37 ms) and a batch waits up to 25 ms for frames, so at fast time bases the old-stamp reading and the
first new-stamp reading often both land in one step. The UI then never sees the old one, and the old failure can still
stop the acquisition one batch late (reproduced by a probe; host only, not yet verified on hardware).

Verification on the unit, before turning it on by default:
1. Add `trig.hw_status = on` to /oos/system.conf, restart oos-ui. CH1 on the probe-comp output, edge rising,
   AUTO sweep, 500 us/div.
2. Level 0.15 V (inside the signal): `:TRIGger:STATus?` must read TD, continuously.
3. Level 0.6 V (above the signal): it must read AUTO, continuously; the frames come at the auto rate.
4. NORMAL sweep with level 0.6 V: no frames, WAIT.
5. `oos-fpgad rd 0x4034` a few times in case 2 and 3: bit 6 and 7 must now come and go (cleared after
   every batch) instead of staying set.
6. Remove the key afterwards unless all of 2-5 hold; if they hold, make it the default.

## Autoset levels from the measure unit (FPGA use)

Measured on the unit with fixes 1-3 and 7: autoset 1.18-1.57 s on the probe-comp output; the two levels stages
(Wide, Fit) take 0.6-0.7 s of it, each waiting for a 240 ms record at 20 ms/div.

The FPGA's ADC measure unit (self-cal.md 2.4) gives every core's
12-bit minimum and maximum (0x1048) and its mean (0x1044, 16-bit scale) over 2^e samples, with no acquisition.
`hal::dho::levels`:
- A run: 0x1040 = (0x1040 & 0x77fff0e0) | 18, then with bit 31; done (bit 30) after 2^18 samples = 1.68 ms;
  per slot 0..7 select 0x1040[10:8], read 0x1044 and 0x1048. The same register handling as the self-cal's
  `adc::measure`, with the shorter exponent and the peaks.
- Slots per channel (assumed, the unit's observation below fits it): 1 channel all eight; 2 channels the lower-numbered channel 0-3, the higher 4-7; 4 channels
  (also three) CH1 0/2, CH2 1/3, CH3 4/6, CH4 5/7. The DDR core order assumed first (CH1 6/7 ...) was wrong (below).
- Codes to volts: the unit reads after the ADC x2 of 0x105c and before the Q10 read-path gain (self-cal.md 13:
  about 6970 codes per volt at 1 V/div, x1.077 = the 7500 per division of the records). So a 16-bit code c is the
  read-out word 32768 + (c - 32768) x dg (dg = the cal record's digital gain without the x2), and its volts follow
  from `seq::volts`. Host test: the levels equal the record path's volts for the same codes at several gains,
  scales and offsets.
- Plausibility: a channel's slots must agree (means within a tenth of the swing plus 375 codes, 0.05 div; a wrong slot
  mapping shows up there unless the channels carry the same signal). The floor was 64 codes: an open CH3 in 4-channel
  mode was refused on the unit (round 8), its cores 4/6 apart by one ADC lane's DC offset (~175 codes, 0.024 div), and the mean must lie between the extremes. Codes 0 or
  4095 mark clipping.

The auto set-up (hardware source) used to ask the acquisition thread for 24 runs (about 40 ms of signal, the full
swing from about 25 Hz) at the wide scale once that scale was applied, rescale on clipping or less than 0.4 div and ask
once more, then fit and go to the search. Fallback to the record stages: no answer within 0.5 s, a channel without a
usable reading, or still out of range after the second request. It was opt-in: `autoset.levels = unit` in system.conf
(or OOS_AUTOSET_LEVELS=unit); by default the record stages found the levels. On a DHO924S (2026-11-15) the unit
answered every request with the levels of an earlier signal.

**The selector is ignored now: every auto set-up takes its levels from the records.** The route through the measure
unit gave wrong scales on the unit, and an opt-in that only a few scopes have set makes Auto give two kinds of result
for the same signal. A stored `autoset.levels = unit` stays in system.conf, so a build from before still reads it; this
build writes `oos-ui auto: autoset.levels = unit is ignored, the levels come from the records` to the UI log once per
process, at the first auto set-up on the hardware, when the system.conf line or OOS_AUTOSET_LEVELS says `unit`
(OOS_AUTOSET_LEVELS wins, as before). The key and that line are removed after a same-input comparison on a DHO924S:
the same signal and set-up, Auto on the build before and on this one, the resulting scales, time base and trigger level
compared. The acquisition thread's levels request (`Shared::levels_want`, `hal::dho::levels`, run while nothing is
armed), the DVM block and `:DEBug:SLOTs?` stay as they are.

Verification of the route, historical: the plan for builds from before the selector was retired. None of it can be
repeated on this build: Auto no longer asks the measure unit, so the log lines below are not written, and
`autoset.levels = unit` only gives the line above. The check that stands for this build is the same-input comparison
above, before the selector and its log line are removed.
1. CH1 alone on the probe-comp output, `:AUToscale`: the UI log (`oos-ui auto: measure-unit levels`) was to show
   about 0..0.3 V, and the final 100 mV/div to match the record-based result (`autoset.levels = records`).
2. Timed as before (8 runs): expected about 0.4-0.6 s less than 1.2-1.6 s.
3. CH1 and CH2 on, a signal on CH1 only: CH2 to read flat and CH1 the swing (slot mapping of 2 channels); then all
   four on (4-channel mapping). A refused channel logged `measure unit [..], records`.
4. A 5 V signal: the first answer to clip at 1 V/div, the second at 5 V/div to fit.

## Autoset search in fewer records

The search went through five time bases (20 ns to 20 ms/div), a record each, from fast to slow so that a coarse rate
cannot fold a fast signal into a period that is not there. On the probe-comp output it took four records, about
0.5-0.6 s. The hardware source now takes three at most (`HW_PLAN` in autoset.rs), on the samples of the acquisition
(the frame behind the record), not the 3600-point screen record:
1. 2 us/div at the full rate: periods up to 8 us (125 kHz and up). It also rules out folding for the next one.
2. One deep record, 1 M points at 2 ms/div (41.7 MSa/s): periods from 0.2 us to 8 ms, so 125 Hz to 125 kHz
   with at least 300 samples per period.
3. 20 ms/div only for a channel the deep record shows fewer than three rises of (or less than 70 % of its height).
The probe-comp output needs two records. Other sources (demo, replay) keep the five time bases. The hardware peak
detect was not used: its window semantics above divider 8 are open (fpga.md).

## On the unit, build d9800d9 (2026-11-13)

Autoset, CH1 alone on the probe-comp output, 6 runs: 0.58, 0.64, 0.73, 0.60, 0.64, 0.74 s (was 1.18-1.57 s with
fixes 1-3, 2.5-5.4 s before them). Search: 2 us/div, then the deep record, sometimes 500 us/div for the final view.
Measure-unit levels -0.05..0.35 V at 1 V/div in the first request, -0.013..0.311 V after the rescale; the records of
the search -0.011..0.312 V. At 1 V/div the unit sees the front end's noise (about +-40 mV) at the full rate; the fit
is the same. The final scale flips between 50 and 100 mV/div because 0.32 Vpp sits on the boundary of `place`.

Several channels:
- CH1 + CH3 (2-channel mode, CH3 open): 2.4 s, trigger level 1.37 V (wrong). The log line was lost in the reboot
  below.
- CH1, CH2 on the probe-comp output, CH3 open (4-channel mode): the measure unit gave CH3 the signal
  (-0.05..0.33 V) and refused CH1 and CH2; the records took over correctly. So the slot map from the DDR core order
  is wrong for 2 and 4 channels (`hal::dho::levels`).
- The unit restarted twice in that window. Evidence says neither was a crash: after the first, `dmesg` ran at
  863 s with an uptime of 1 min, i.e. a kexec start of the OOS kernel (oos-update's install/trial start), not a
  reset; the user also power-cycled deliberately at about 16:55 to confirm build 165356, and was changing the time
  base in the second window. `kernel.panic = 0`, so a panic would hang, not restart. pstore (ramoops is registered;
  mounted read-only for the check, then unmounted) holds no `dmesg-ramoops` panic record, only the console of the
  last boot, which ends in a regular kexec start. So no crash evidence for the 8 MB read.
- The CH1 + CH3 trigger level of 1.37 V was not reproduced; its log line went with the restart. It ran the
  measure-unit path with two channels and the wrong slot table: CH1's levels came from the cores of CH3 (open).

Trigger status from the SCU (`trig.hw_status = on`, oos-ui restarted, CH1 probe-comp, 500 us/div, 10 reads of
`:TRIGger:STATus?` each): Auto sweep level 0.15 V TD 10/10 (74 frames/s); level 0.6 V AUTO 10/10 (6 frames/s);
Normal sweep level 0.6 V WAIT 10/10 (0 frames/s); Normal 0.15 V TD. 0x4034 now changes: 0x0c2/0xcd2 while
triggering (bits 6 and 7), 0x012 then 0x492 while auto-firing (bit 7 without bit 6), as traced. All verification
steps hold: the branch makes it the default (`trig.hw_status = off` restores the software status). system.conf was
restored afterwards.

Fix (branch fix/autoset-multich): the measure unit only with one channel on; the deep record at 100 k points with
more than one channel (0.8 MB at 4 channels, 33 samples a period at 125 kHz). Open: whether an 8 MB read itself
crashes the unit (a user-chosen 1 M depth with 4 channels takes the same read). The slot map came later
(branch fix/meas-slots): the unit's observation fits it, and the measure unit is used with several channels again.

## Slot map cross-check (for unitlab)

The slot table is assumed; since branch fix/meas-slots
`hal::dho::levels::slots` follows it (the auto set-up used it with any channel set until the levels selector was
retired; Auto reads the records now). This check confirms it on the unit without moving a cable.
`:DEBug:SLOTs?` runs the unit once (2^18 samples per core) and answers the previous query: `<request>;min,max,mean;...`
for slots 0..7 (12-bit min and max, mean on the 16-bit scale). Send it twice about 0.3 s apart and use the second
answer; repeat 3 times per case.

Set-up: probe-comp (1 kHz, 0.3 V) on CH1 and CH2, CH3 and CH4 open (as the unit is cabled). Every channel 100 mV/div,
DC, Auto bandwidth, 500 us/div, Auto sweep, Normal acquisition. The measure unit reads after the front end, so a
channel's offset moves its slots' mean: CH2 at offset +200 mV (2 div) tells its slots from CH1's (offset 0) though both
carry the square. Restore the user's settings afterwards.

| Case | Channels on | Expect (s = square at offset 0, s+ = square 2 div higher, f = flat) |
|---|---|---|
| 1 | CH1 | slots 0-7 s |
| 2 | CH1, CH2 | 0-3 s, 4-7 s+ (lower channel 0-3, higher 4-7) |
| 3 | CH1, CH3 | 0-3 s, 4-7 f |
| 4 | CH2, CH3 | 0-3 s+, 4-7 f (CH2 is the lower channel now) |
| 5 | CH1, CH2, CH3 | 0, 2 s; 1, 3 s+; 4, 6 f (4-channel mode; 5 and 7 are CH4's, off) |
| 6 | CH1-CH4 | 0, 2 s; 1, 3 s+; 4-7 f |

A case that differs: note the slots that swing. (The check of `:AUToscale` per case is gone with the route: Auto
reads the records whatever `autoset.levels` says.)

## Status (feat/trigger)

| Fix | State |
|---|---|
| 1 fast auto trigger in the levels stages | done, 22e1504 |
| 2 one stamped record per stage, Wide+Fit merged | done, a5a827c |
| 3 keep the fit without a period | done, d0d90f8 |
| 7 level from top/base | done, 8f6f7f9 |
| 4 software comparator = hardware, hysteresis table | done, ed4d03c |
| 8 autoset noise reject, opt-in (Trigger > Auto noise rej.) | done, 417a81c |
| 5 status from 0x4034 | verified on the unit 2026-11-13; default on in fix/autoset-multich |
| 6 counter for the time base | dropped (team-lead, 2026-11-13): after fix 2 a search stage costs one record (tens of ms below 2 ms/div), while the counter needs a 0.25 s gate plus 0.1 s and its threshold (0x2200/0x2204) is not understood (counter.md) |
| (a) autoset levels from the measure unit | retired: on the unit (2026-11-15) it answered with stale levels, so Auto missed a 5 MHz sine of 0.2 Vpp; every auto set-up uses the records and `autoset.levels = unit` is ignored (one log line); the key goes after a same-input comparison on a unit |
| autoset search in at most three records | done; on-unit timing pending |
| F1 flicker | done: at minimum persistence the picture is graded against the per-frame maximum times the frames in it (`picture_ref` in ui.rs), so equal frames give equal brightness whatever the batch size. F2 (fixed picture window) not needed |

Not yet measured on the unit: autoset time with these changes, and the noisy 5 V signal before and after.

## Open

- Measurement on the user's noisy 5 V signal is pending. It should confirm fix 3 (autoset restore) and fix 4 (false
  TD) as the cause of "hard time locking in".
- Why one autoset run in three finished the 20 ms/div stages in 1.2 s is not explained.
- The stock autoset minimum frequency and its time on the same signal are not measured.
