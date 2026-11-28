# Changes

## 0.2.3

Released on 2026-11-27. Waveforms a second at slow time bases and reliability. From 2 ms/div on, the acquisition
no longer waits for a record that cannot come, and the next record is armed while the last one is prepared for the
screen: in XY with two channels on a DHO924S 12.1, 23.1 and 44 waveforms a second at 5, 2 and 1 ms/div (0.2.2: 8.6,
13.1 and 34; fumingcaps' fork 0.2.2 measured on the same unit and set-up: 10.8, 16.2 and 32.5). A deep record stopped
at a short time base keeps its whole length again (#47). The card and a USB stick are left clean at power off, restart
and update, a stalled record transfer costs 1 s instead of 10 s, and Dots has an Auto choice. Several ideas come from
fumingcaps' fork (0.2.2), named at each entry. On a DHO924S: `tools/device-test.py` 60 pass and the two known
failures of 0.2.2 (an offset at 100 mV, the generator's middle at high amplitudes); `tools/device-bench.py` at 19 of
the 22 views more waveforms a second than 0.2.2 (up to 2.7 times at 4 channels, Peak, 100 us/div), at the other three
0.4 to 0.9 % fewer, within the noise of the runs; a power off, a
restart and an update by kexec left the data partition clean. The problem known in 0.2.2 (`:WAVeform:MODE RAW` after a
STOP at deep memory answering the screen's points) has the cause of #47 and was not seen since.

Added:

- Display > Dots has a third choice, Auto: lines, with the samples the scope really took marked over them once they
  lie 8 pixels or more apart (the fast time bases), and dots in XY. Off now joins the points in XY too. The idea comes
  from fumingcaps' fork (0.2.2) ([First Steps](wiki/First-Steps.md)).

Changed:

- More records a second reach the screen at slow time bases: after a record that lasts 25 ms or more the acquisition
  no longer waits for a second one that cannot come, and the next record is armed while the current one is still
  being prepared for the screen. Two channels, XY and YT alike: 5 ms/div 12.1 instead of 8.6 records a second (97 %
  of the time covered), 2 ms/div 23.1 instead of 13.1 (92 %), 1 ms/div 44 instead of 34 (70 %) (unit). The idea
  of the first part comes from fumingcaps' fork (0.2.2). `acq.prearm = off` in system.conf is the way back for the
  second part.

Fixed:

- Power off and Restart in the power dialog, and the restart into an update, first unmount a USB stick and leave the
  card's data partition read only, so neither is left half written
  ([Updates and going back](wiki/Updates-and-Going-Back.md)).
- A deep record (10 M to 125 M points) stopped at a short time base and then zoomed out shows its whole length again,
  not only the few microseconds around the trigger that were on the screen (#47, reported on a DHO804; unit).
- A record transfer the FPGA does not finish stops the acquisition for 1 s instead of 10 s; the scope then sets the
  acquisition up again by itself, waiting longer when it happens again and again. `:SYSTem:STATe?` counts them
  (`dma timeouts`).
- A set-up or mask saved to a slot, and the screen's set-up kept across power cycles, are synced before they replace
  the old file: switching the scope off at the mains right after a save leaves the old file or the new one, never a
  part of it ([First Steps](wiki/First-Steps.md)).

## 0.2.2

Released on 2026-11-26. Mostly waveforms a second: the screen follows the panel's refresh, the drawing of Normal,
Peak, High res, Average and zoom runs on the four drawing cores, the short time bases interpolate in fixed point, and
the run state box shows the waveforms a second. Several of these ideas come from fumingcaps' fork (0.2.1), named at
each entry; its timing shortcuts that change the picture or the measured values were not taken. On a DHO924S, measured
the same day with `tools/device-bench.py`, this build reaches the screen with more waveforms a second than that fork
at 14 of 18 views, and fewer at 4 channels at 5 ns/div and in Peak detect. Further: the Bode page (number pad, Lin /
Log sweep, CSV, Vrms), the rear USB port as a network link (off by default), fixes from the forum (the trigger on the
other slope of a slow, noisy signal, #578 and #581; persistence, the picture while the scope waits) and from W4R's OOS
Plus fork. All of it is tested on the host; marked "(unit)" where it also ran on a DHO924S. A build of main from the
same day ran `tools/device-test.py` on a DHO924S.

Known: after a STOP with a deep memory (10 M to 125 M points), `:WAVeform:MODE RAW` sometimes answers the 3600 points
of the screen instead of the raw record around it; the screen and the other modes are not affected. Seen on a DHO924S
in `tools/device-test.py` (`raw_window_is_one_unbroken_signal`), not every time; the cause is still open.

Added:

- Bode: a tap on the Amplitude opens the number pad, so the generator takes any amplitude from 10 mVpp to 20 Vpp
  (350 mVpp, 1.25 Vpp), not only the 1-2-5 steps of - and +; from such a value - and + go to the next step
  (#52, [Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
- The Bode plot shows the values of its gain and phase axes at round steps (#387,
  [Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
- Bode: with the menu closed, the Multipurpose 2 knob moves the cursor over the plot; before, only the menu's Cursor
  row did, and the menu covered half of the plot
  (#50, [Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
- Bode: **Sweep** Lin / Log now spaces the frequencies of every sweep and sets the frequency axis to match. **Gain
  unit** shows the gain in dB or in V/V
  ([Measurements and Analysers](wiki/Measurements-and-Analysers.md#analysers)).
- Bode: **Save CSV** writes the points of the last sweep to the storage: frequency, gain and phase, one line a point
  (#53, [Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
- The Manchester decoder shows the frame check of an Ethernet frame (10BASE-T): the last four bytes of the frame as a
  check, marked where the CRC-32 over the frame is another. As bytes alone a good frame and one with a byte changed
  looked alike. A frame the record cuts off, or one shorter than a frame can be, has no check.
- A tap on a value in the measurement strip opens the list of selected measurements with that one in focus, to remove
  it or change its settings ([Measurements](wiki/Measurements-and-Analysers.md#the-strip)).
- The rear USB port can be a network link to one computer: **System > Network > Remote services > USB network** (off
  by default; tried on one scope with a Mac and Windows 11, not yet with Linux). The computer sees a network adapter,
  the scope is at 192.168.235.1 and every remote service and SSH work over the cable
  ([Remote control](wiki/Remote-Control.md#usb-cable), #235) (unit).
- While the scope runs, the run state box at the top left shows the waveforms a second that reach the screen and the
  share of the time they capture, for example `14.8k wfm/s 0.7%` ([First Steps](wiki/First-Steps.md)). The idea
  comes from fumingcaps' fork.

Removed:

- The image's busybox no longer holds `telnetd`, the telnet client, `httpd` or `tc`, and `nc` no longer listens
  (`nc -l`); nothing in OOS started them. busybox is now built from its source with a configuration of OOS
  ([network.md](docs/network.md), ADR 0078, #331).
- System > Opt. memory and Probe optional memory: hardware segments above 256 MiB read back the samples of the
  segment 256 MiB below them, so the upper half is not usable. Hardware segments use the lower 256 MiB again, as
  before 0.1.15
  ([horizontal-config.md 1.8](docs/protocols/horizontal-config.md#18-frame-memory-above-256-mib-not-usable)).
  A `mem.upper` line left in `/oos/system.conf` is kept and does nothing (unit).

Changed:

- oos-ui is built for the scope's small cores (Cortex-A53), where nearly every frame is drawn: 5 to 10 % more
  waveforms a second (DHO924S, 1 channel at 50 ns/div 7,550 -> 8,280), 32 instead of 28 pictures a second with 4
  channels at 5 ns/div. The idea comes from fumingcaps' fork.
- While the scope runs, the acquisition thread runs at real-time priority and the fast cores and the GPU do not drop
  to their lowest clocks; STOP gives the clocks back. 2 to 7 % more waveforms a second at the short time bases
  (DHO924S, 1 channel at 5 ns/div 7,230 -> 7,710). `perf.fifo = off` and `perf.clocks = off` in system.conf turn
  them off ([performance plan](docs/fork/perf-plan.md)).
- Average folds many more waveforms a second into its average, made on the four drawing cores, and the picture shows
  the one averaged trace instead of each step of the average one over the other; the picture rate holds with several
  channels on ([Features](wiki/Features.md)).
- Average folds its frames on the four drawing cores in runs, applied to the average in order: 2,240 -> 3,320
  waveforms a second with 4 channels at 1 us/div on a DHO924S, the same average up to rounding. The idea comes from
  fumingcaps' fork.
- Batch mode: at short time bases the scope arms only as many frames as the screen's workers can draw in one picture
  and waits for them, instead of reading batches it then drops; `acquired` and `dropped` of `:SYSTem:STATe?` fall
  towards `used` ([SCPI](docs/scpi.md)). 11 to 20 % more waveforms a second reach the screen (DHO924S, 1 channel at
  5 ns/div 7,230 -> 8,030; 4 channels at 200 ns/div 1,390 -> 1,670).
- Acquisition: a batch's register writes wait once after each group instead of after every write (75 waits of at
  least 10 us a batch became 2); 8 to 13 % more waveforms a second reach the screen at the short time bases
  (DHO924S, 1 channel at 5 ns/div 6,060 -> 6,830).
- Bode: - and + step the generator amplitude by 10 mV up to 100 mV and by 50 mV above, and **Amp unit** shows and takes
  it in Vpp or Vrms; `:BODE:AMPLitude` sets it in Vpp
  ([Measurements and Analysers](wiki/Measurements-and-Analysers.md#bode-with-an-external-generator)).
- The short time bases (fewer samples than screen columns) interpolate their points in fixed point, as fumingcaps'
  fork does: about half the cost of a frame's points on the scope's small cores, more waveforms a second at 5 to
  200 ns/div. The trace stays within a pixel of the one before.
- The screen is drawn at every third refresh of the panel (32.5 pictures a second on a DHO924S, whose panel runs at 97.4
  Hz) instead of on a 30 Hz timer of its own, so its pictures no longer beat against the panel; `pacing.clock = timer`
  in `/oos/system.conf` goes back to the timer, and a monitor on HDMI keeps it ([ADR
  0010](docs/adr/hardware/0010-unverified-hardware-functions-are-opt-in.md)).
- The GPU helper may run on every core instead of only the two fast ones it shared with the screen loop and the
  acquisition: in Average with 4 channels the screen loop no longer waits for it, about 10 % more waveforms a second.
- In the menus a setting that is only off or on is one switch instead of the two buttons Off and On: a tap anywhere on
  it switches it (#55, [First Steps](wiki/First-Steps.md)).
- Display (lines, not dots): a trace drawn from a record (short time bases, Average, Peak, High res, zoom) is as bright
  on its vertical edges as on its flat parts; it was up to four times dimmer on the edges. The pixels lit are the same.
- The number pad, the generator's frequency pad and the hex pad of a bus trigger open large in the middle of the
  screen, with the value in a field above the keys; the cursor menu opens at the top, so its readouts stay in sight
  ([First Steps](wiki/First-Steps.md)).
- Peak and High res draw their records on the four drawing cores, as Normal does, instead of one by one in the
  picture loop: more waveforms a second and a steadier picture rate with several channels on
  ([Features](wiki/Features.md)) (unit).
- An on/off switch that is on fills its whole field white with dark text, like a chosen option, and its slide switch
  turns dark with a white knob, so the state shows at a glance ([First Steps](wiki/First-Steps.md)).
- The LAN and WLAN boxes of the top bar no longer show the scope's address by default: they show their name and a
  green dot while connected, or a dash without a link, and are only as wide as that, which leaves the top bar more
  room. A picture or photo of the screen no longer passes the address on. **System > Network > Show address** shows
  it again ([Features](wiki/Features.md)).
- The top bar holds Display and Storage; Measure and Cursor are their front-panel keys and entries of the start menu.
  The Measure key held adds the next usual measurement, as the press-and-hold on the Measure button did; that short
  menu is gone ([Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
- Display: at the short time bases, where a frame is drawn from its 3600 interpolated points, 11 to 16 % more
  waveforms a second reach the screen (DHO924S, 1 channel at 5 ns/div 6,060 -> 6,900; 4 channels at 200 ns/div
  1,150 -> 1,340); the picture is the same.
- A trigger type keeps its own values (width, pattern, times, lower level) and gets them back when chosen again; each
  channel keeps its own trigger level as the source ([First Steps](wiki/First-Steps.md)).
- With the zoom on, the main and the zoom picture are drawn on the four drawing cores, as without it, instead of one
  record at a time in the picture loop: more waveforms a second and a steadier picture rate
  ([Features](wiki/Features.md)) (unit).

Fixed:

- A channel switched off with its menu's On, not with its key, gives the vertical knobs to a channel still on, as the
  key does; before, V/div and the offset turned the channel that was off (#523,
  [First Steps](wiki/First-Steps.md)).
- `:CHANnel<n>:OFFSet` and `:SCALe` keep the offset within what the scale can reach at once: a query in the same line
  answers the offset in force, and a line of commands gives the same offset whether or not a frame ran between them.
  Found by W4R's OOS Plus fork ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
- Cursor: - and + on a voltage cursor (A and B in Volt, Y1 and Y2 in XY) move it up and down the right way round:
  + raises its value, as it moves a time cursor to the right (#248,
  [First Steps](wiki/First-Steps.md)).
- The Cycle measurements (Cycle mean, RMS and area, Cyc top, base, amplitude, pk-pk, max and min) have a value when
  the one whole cycle on screen lies between two falling edges, as the period and the duty cycle already had; found
  by W4R's OOS Plus fork ([Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
- The decoders and the protocol trigger read a record taken in Peak detect. Its points are minimum and maximum in
  turn, so every edge passed the threshold three times: a LIN frame at 2.5 MSa/s came out with no sync measured and
  every byte wrong, while the same line decoded in Normal. They now read the mean of every point and its neighbour
  ([Features](wiki/Features.md)).
- The eye page no longer takes all the memory of the scope when a bit rate from a faster time base is kept at a slow
  one: a rate the record has under two samples a bit for is found again from the record when it was found from one,
  and a rate that was set stays and the page says that it needs a faster time base. The clock recovery takes no
  bit shorter than half a sample, which bounds the eye, the jitter figures and the TIE trend for every caller. Seen
  on a unit: the program was stopped by the kernel at 3.7 GB
  ([Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
- Display: at 10 us/div to 1 ms/div the screen again keeps its full picture rate on the panel's clock (it had dropped
  to 23 to 29 pictures a second since the frame loop follows every third vblank).
- The history keys of the front panel step the right way: `<` goes back to older records, `>` forward to newer ones
  ([front panel](docs/protocols/frontpanel.md)) (unit).
- The Manchester decoder reads a long packet whose sender's clock is a little off the rate set. Its bit clock now
  follows the edge in the middle of every bit, not the first edge of the packet: a packet of 1500 bytes at 200 ppm from
  the rate went wrong from its byte 234 before, as a frame of 10BASE-T (880 bits) did on a unit with a wrong byte and
  a wrong frame check. A rate set 8 % off still reads the line.
- While the scope ran with a record of more than 262144 points that came faster than it was measured, Frequency,
  Period, the widths, rise and fall time, Top and Base stayed on `Computing`; they now show the value of the last
  record that was measured ([Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
- The MIL-STD-1553 decoder reads a bus a few percent off its rate: it follows the edge in the middle of every bit
  from bit to bit. It sampled the 17 bits of a word on a 1 us grid from the sync, and on a bus 4 % slow the later
  bits fell into the wrong half: on a capture of a real bus 37 of 71 words were misread or had a parity error, now 2
  (the capture's own faults) ([Features](wiki/Features.md)).
- After a STOP of a deep record, `:WAVeform:MODE NORMal` returns what the screen shows also when a measurement needs
  samples, not only the window read at the STOP ([SCPI](docs/scpi.md)) (unit).
- With a display persistence time (100 ms, 500 ms and longer) the trace no longer flickers or pulses at slow time
  bases and deep memory. The picture faded on every screen refresh, also while it waited for the next record, so the
  newest trace faded out before the next one came. It now fades when a new record arrives, by the time since the last
  one: the newest trace stays at full brightness until the next record replaces it
  ([First Steps](wiki/First-Steps.md)).
- Touch: two fingers held still on the plot are a pinch and no longer open the context menu of a long press (#590).
- A remote command over SCPI (port 5555), VXI-11 or HiSLIP is answered as soon as it arrives, not at the next picture:
  `*OPC?` in Run takes a few milliseconds instead of 12 to 30 ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)) (unit).
- In roll mode the state box at the top left says ROLL instead of TRIG'D, as does the line of the HDMI workspace
  ([Features](wiki/Features.md)).
- SCPI: `*RST` also sets the waveform transfer back (`:WAV:SOURce`, `:MODE`, `:FORMat`, `:STARt`, `:STOP`), so a
  page left by an earlier read no longer cuts the next one ([docs/scpi.md](docs/scpi.md)).
- A remote command that exists but gets a value it does not take (`:TRIGger:HOLDoff 11`, `:CHANnel1:PROBe 0`,
  `:ACQuire:MDEPth 7`, `:TIMebase:SCALe x`, ...) leaves `-224,"Illegal parameter value"` with the value in
  `:SYSTem:ERRor?`, no longer `-113,"Undefined header"`, which now only means the command is not known
  ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
- A line of a setup file that is reported as bad leaves the setup as it was: before, the Bode plot, spectrum, eye,
  magnetics, inverter, mask zone, logic decoder and signal simulator lines kept the values read before the bad one
  ([First Steps](wiki/First-Steps.md#saving)).
- At 0.5 and 1 ms/div a slow edge, such as a sine of 50 to 250 Hz or mains hum picked up by a probe, put only one
  record every few seconds on the screen; the others were left out as if they had not been taken at the trigger point.
  They reach the picture again, some 30 a second.
- Display: a Peak detect picture below the full sample rate at the short time bases (for example 1 channel at 625 MSa/s)
  is drawn from its minimum and maximum pairs, not interpolated as if they were plain samples.
- With only noise on the source, the spectrum's THD, SNR, SINAD, SFDR and ENOB were figures of a "fundamental" found
  in the noise; they now show no value, and `:SPECtrum:ITEM?` answers `9.9E37`
  ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
- An SPI decoder on a record with too few samples for its clock no longer lists words that are none. At 200 kbit/s in a
  record of 125 kSa/s a frame of 16 words read "05 05 05 05" and the frames of one word around it gave nothing. Where
  more chip-select frames have clock edges and no whole word than frames with a word, the band now says "Frames shorter
  than a word: too few samples for the clock, or Data bits", and so it does for Data bits above the frame's length.
- `:TIMebase:SCALe` from a script or the MCP tool keeps the point of Horizontal > Expand around in place and the zoom
  inside the new time base, as the knob and the number pad do; before, the delay stayed as it was. Found by W4R's OOS
  Plus fork ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
- Trigger: on a slow, noisy signal (mains hum picked up by a probe, a 50 Hz sine at 0.5 ms/div) a record the hardware
  triggered on the other slope no longer shows as a mirrored trace among the others (#581, #578).
- A new volts per division, offset or channel while the scope waits for a trigger draws the last record again at its
  own volts. The picture kept its old height and place before, so the trace read wrong values against the grid until
  the next trigger ([First Steps](wiki/First-Steps.md)).
- A new time base while the scope waits for a trigger draws the last record at its own times, in the middle of the
  wider screen, instead of stretching it over the whole screen ([First Steps](wiki/First-Steps.md)).

## 0.1.15

Released on 2026-11-21. Fixes from the forum's reports on 0.1.14 (the picture while the trigger level turns, level
50 % with AC coupling, the USB stick going back, SSH on IPv6) and from W4R's pull requests (Run after Single, the I2C,
UART, CAN and LIN decoders, the spectrum's fundamental, CSV references), a stricter web server, and the memory above
256 MiB for hardware segments, off until a probe on the unit finds it. Under the hood the acquisition loop runs on a
simulated unit on the host, the model and the store are crates of their own, and the board family is a parameter of
the build, the tools and CI; none of this changes what the scope does. All of it is tested on the host; marked
"(unit)" where it also ran on a DHO924S. A build of main from the same day ran on a DHO924S from its kexec start and
its first power-on, which confirmed it.

Added:

- **System > Probe optional memory** probes the memory above 256 MiB for every segment size of the Acquire menu's
  depths and switches it on when every size held; **System > Opt. memory** switches its use off and on again (on
  without a probe's yes probes first). Off by default; kept in system.conf (`mem.upper`, `mem.upper.found`)
  ([horizontal-config.md 1.8](docs/protocols/horizontal-config.md#18-frame-memory-above-256-mib-not-usable):
  removed again after 0.1.15).
- Hardware segments can use the acquisition memory above 256 MiB where the unit has it: twice as many segments of a
  size. The stock software uses only 256 MiB; the other half was found by observation and measurement on a unit. It
  is off until **System > Probe optional memory** found it on the unit (next entry), and a short probe at the first
  recording of a segment size the button did not probe checks it again. System info shows whether it is in use
  ("Optional memory")
  ([horizontal-config.md 1.8](docs/protocols/horizontal-config.md#18-frame-memory-above-256-mib-not-usable):
  removed again) (unit).
- A Windows button under the zoom magnifier opens the Windows menu ([First Steps](wiki/First-Steps.md)).

Interface:

- `GET /cmd` (experimental): a request with one command a remote may not give is refused as a whole, and none of its
  commands runs. Before, the allowed ones ran anyway ([docs/http.md](docs/http.md)).
- Every answer of the web server has `Cache-Control: no-store`, also a 503 busy, and the 202 of an MCP notification
  has no `Content-Type` instead of an empty one ([docs/http.md](docs/http.md)).
- The web server tells the methods of HTTP apart: each route takes the method of its reference (and `HEAD` where it
  takes `GET`, but `/cmd` and the live pictures), another method gets 405 with an `Allow` header, and a `HEAD` gets
  no body. Before, every
  method but `POST` was taken as `GET`, so `POST /wave.csv` gave the CSV and `GET /mcp` an MCP parse error
  ([docs/http.md](docs/http.md)).
- `POST /update` (stable) answers a refused package with 409 instead of 200 (the body still says `REFUSED: <reason>`),
  and `POST /waveform` (stable) answers a request without a slot from 1 to 10 with 400 instead of 409. A client can
  tell from the status that nothing was installed or loaded ([docs/http.md](docs/http.md)).
- `GET /lxi/identification` (stable) names the unit's model, as `*IDN?` does. It named every unit a DHO924S, so a
  DHO804 or DHO914 was found as one in an LXI discovery ([docs/http.md](docs/http.md)).

Removed:

- Builds without some decoders: `OOS_DECODERS`, `OOS_DECODERS_OFF` and the Cargo features `dec-*` are gone, and every
  decoder is always in oos-ui, as it was in every release image. System > Features leaves decoders out at run time
  ([protocol-modules.md](docs/protocol-modules.md#leaving-decoders-out), ADR 0071).

Changed:

- A picker longer than the screen scrolls by its bar, a finger and the knob, as the other lists do (ADR 0006): a WLAN
  scan lists every network it found, not the 17 strongest, and the Bluetooth pickers every device, not the first 18.
- The full-screen button at the top right of the plot stays in place: a drag that starts on it no longer moves it
  ([First Steps](wiki/First-Steps.md)).

Fixed:

- Level 50 % (a press on the trigger level knob, Trigger > Level 50 %) with AC or LF reject trigger coupling sets the
  level halfway through the signal as the trigger sees it, around the signal's mean. It set the middle in volts, which
  lay above the whole swing of a signal that does not cross 0 V, and the trigger did not fire
  ([First Steps](wiki/First-Steps.md)).
- The CAN and CAN-FD decoders keep their bit timing on a line that is slow on its way back to recessive: they
  resynchronise on the edges to dominant alone, as a node does. Resynchronised on every edge, they sampled the bit
  behind a slow edge in its neighbour: on CAN_H at 500 kbit/s, back at the threshold 1.1 us late, a frame of every
  cycle had a wrong CRC or a wrong identifier, and frames were missed ([Features](wiki/Features.md)) (unit).
- The start from the stock system (the one-shot) and `card-install.py` take a card only when its partition table also
  has the stock `backup` partition, as the update already did: OOS keeps its previous image right after it.
- A CSV file loaded into a reference takes the time between its samples over its whole time column, not from its first
  two lines: a file that writes its times with a few digits read every frequency up to a percent off, and one whose
  first two lines have the same rounded time was refused. In a file of several sweeps the longest one gives the step
  ([First Steps](wiki/First-Steps.md#saving)).
- At short time bases, no stray trace now and then from a record joined with older memory before the trigger (a step
  about 38 us left of the trigger at 10 us/div, 1 kpts). The first record after each arm of a long batch is left out,
  which costs one record of 26 to 32 (unit)
  ([docs/protocols/acquisition-start.md](docs/protocols/acquisition-start.md)).
- The I2C decoder no longer calls the last byte of a read an error: a controller ends every read by not acknowledging
  its last byte, so on a working bus every read was red on the band and an Error (NACK) event of a search. That byte
  is still marked `N`; a byte not acknowledged anywhere else stays an error ([Features](wiki/Features.md)).
- An update that brings another device tree starts by kexec again when the loader seeded the kernel's address
  randomisation: the seed is carried into the new tree as 0, which kexec-tools requires (issue #193; host test; the
  developer's unit writes no seed, so it has not run on a unit).
- The LIN decoder reads a bus at a rate that Decode > Baud does not list: it measures the bit time of each frame on
  its sync field, as a node does, and Baud is only for a record without a readable sync. A frame whose sync is not
  0x55 is listed with its sync as the error, not left as a break alone, and a byte that comes later than a frame may
  last is no longer taken for its checksum. Found on a capture of a real bus at 18350 bit/s, which read nothing but
  breaks at every Baud but 19200 ([Features](wiki/Features.md)).
- A time measurement drawn with Labels on trace whose span runs off the right of a narrow view has
  its label at the right edge of the plot, not at the left; with its edges far off the screen a build with overflow
  checks no longer stops ([Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
- The channel traces no longer drop out of single pictures while the scope runs with measurements that are computed in
  the background: the answer of such a measurement cleared the picture until the next record came, so on a DHO924S a
  third of the pictures had no traces, and with persistence the collected picture started over (unit)
  ([Measurements and Analysers](wiki/Measurements-and-Analysers.md#measurements)).
- A setting changed while running, such as a step of the trigger level or the position, keeps the picture on the
  screen until the next record replaces it. Before, the screen went empty at once. With a Normal sweep and a level
  outside the signal it stayed empty, so the trigger looked broken (unit) ([First Steps](wiki/First-Steps.md)).
- `:REFerence:VSCale 2`, `:VOFFset 0.1`, `:COLor RED`, `:LABel:CONTent` and `:SHOW 1|0` without a slot set the
  selected reference slot, as [docs/scpi.md](docs/scpi.md) says. A value that read like a slot (a number, or a word
  starting with R) was taken for one and refused with -224.
- On the live acquisition, Run after a Single (`:RUN` after `:SINGle`, or Run/Stop after the Single key) goes back to
  the sweep before the Single, Auto or Normal; it went to Auto, so a Normal sweep was lost after every Single. A stored
  replay and SIM still go to Normal ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
- A screenshot through MCP or `/screen.bmp` no longer stops the screen while the picture is encoded: the screen is
  copied, and the picture made beside the frame loop.
- A SINGLE after Default (`*RST`), after recalling a set-up or after leaving a reference or SIM session ends with its
  record again: the set-up that came in set the hardware session's counters back, and the second such SINGLE in one
  run of the scope waited forever ([First Steps](wiki/First-Steps.md)) (unit).
- The spectrum page and `:SPECtrum:ITEM? F1` find the fundamental of a square or a ramp with few periods on the
  screen: a 10 kHz square at 50 us/div read 16.2 kHz, a ramp 12.3 kHz, and THD, SNR, SINAD, SFDR and ENOB were
  figures of the wrong lines. The window of the distortion figures follows the periods in the record (unit)
  ([Measurements and Analysers](wiki/Measurements-and-Analysers.md#spectrum)).
- SSH listens on IPv4 only while `net.ipv6` is off (the default), as the web remote, SCPI and VXI-11 do. It listened on
  IPv6 too, where only the firewall kept connections out ([docs/network.md](docs/network.md#8-ipv6)).
- The guide no longer says that the USB stick writes any version: the stick keeps a build on the card that is as new
  as its own or newer and only selects it, so going back to an older build needs an empty `oos-reinstall.txt` next
  to the `.GEL`, and makes no rollback image ([Updates and Going Back](wiki/Updates-and-Going-Back.md)).
- After STOP the record on screen is the newest one the hardware took, and it stays the record measured and read
  out: a record of the whole memory is no longer replaced by a view read again about 90 ms later, and `*OPC?` after
  `:STOP` answers once the record of the STOP is in place, so `:WAV:PREamble?` and `:WAV:DATA?` describe the same
  record ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
- The UART decoder lists no false first characters when a record begins inside a character: the first falling edge
  of the record was taken for a start bit, and with characters back to back the wrong framing ran on (FF, ED in front
  of a 9600 Bd text line). Up to four real characters at the very start of such a record are left out rather than
  guessed; a record that begins on the idle line a few bit times before a character of a regular stream keeps it
  (unit) ([Features](wiki/Features.md)).
- Opening the web page `/update` no longer stops the screen for as long as `oos-update status` runs: the page is made
  beside the frame loop.
- The web page `/update` shows "no answer within 10 s, stopped" when `oos-update status` hangs, instead of waiting for
  it and keeping the web server's threads for large answers busy.
- A web client that does not read its answer (a page, a refusal, the result of a waveform upload) no longer holds
  the screen for up to 2 s per answer: the answer goes out as the client takes it ([ADR 0066](docs/adr/README.md)).

## 0.1.14

Released on 2026-11-19. Fixes from the review of 0.1.13 and from the forum's and the issues' reports, Bluetooth and a
WLAN stick with its driver, mice and keyboards, a number pad for values, and the DHO802/DHO812 verified by a user's
install. Telnet, the native Windows build and the frames draw path are gone. The code of oos-ui is split into crates and
tables of pages and services without a change of what the scope does. All of it is tested on the host; marked "(unit)"
where it also ran on a DHO924S. The release build itself ran on a DHO924S from its kexec start (the device tests of tier
a0); its first start from power-on, which confirms an update, was not tried before the release.

Added:

- A number pad for the values of a channel's scale and offset, the time base and its position and the trigger level
  (#22): a tap on the value opens it, a key with the unit (`mV`, `V`, `µs` ...) sets it, as `:CHANnel<n>:SCALe` and
  the other remote commands do ([First Steps](wiki/First-Steps.md#the-keyboard)).
- USB and Bluetooth mice and keyboards ([First Steps](wiki/First-Steps.md#mouse-and-keyboard)): the mouse is the
  finger, with a pointer while it is in use that moves in even steps; the keys stand in for the front panel and type
  into the on-screen keyboard. oos-ui takes them for itself, so no key reaches the console shell behind the screen
  (unit, with a BLE keyboard and touchpad).
- Bluetooth through a USB stick ([bluetooth.md](docs/bluetooth.md), ADR 0057): a TP-Link Archer TX10UB Nano is
  switched out of its driver-CD mode, its Realtek 8851BU gets its firmware, and BlueZ runs on a system bus of its own;
  pairings are kept on the data partition (unit: a BLE keyboard with touchpad paired, used, and reconnected after a
  power cycle).
- System > Network > Bluetooth ([bluetooth.md](docs/bluetooth.md#on-the-scope)): find, pair, connect, disconnect and
  forget mice and keyboards; a keyboard's passkey is shown on the scope. While a Bluetooth stick is there, a `BT` box
  in the top bar beside the WLAN box: green while a device is connected, a tap opens the page (unit).
- WLAN on the TP-Link Archer TX10UB Nano (Realtek RTL8851BU, 2.4 and 5 GHz; [wlan.md](docs/wlan.md), ADR 0027):
  `rtw89` of Linux 6.18.63 is built as modules beside the 6.12 kernel, and `oos-wlan` picks it by the stick's id
  (unit: a saved WPA2 network joined on 5 GHz, DHCP, about 84 Mbit/s sent).
- `tools/plan-matrix.sh` also covers averaging, the logic analyser, roll and scan, the generator, LA thresholds, the
  cold-boot dry run and the PLL table of another clock.
- `oos-fpgad made-up-cal DIR` writes a made-up calibration set: every calibration file the register sequences read,
  with invented values that mean nothing for a scope. `tools/compare-base.sh` uses it when there are no files of a
  unit, so CI now also compares the register values that calibration changes.
- `tools/device-deploy.sh` checks every uploaded file with SHA-256 (unit); `device-deploy-ssh.sh` is gone.
- `tools/check.sh` has a `sim` layer (not enforced) for the Docker and QEMU simulations.
- `tools/device-test.py --changed BASE` runs only the device tests a change reaches (documents and CI: the six smoke
  tests). A failed test runs again (`--retries`); one that passes then is reported as FLAKY. A failure that a known
  run of main has too (`--known`, `--save-known`) is reported as KNOWN, except a differing register sequence and a
  failed smoke test. Neither FLAKY nor KNOWN fails the run. The register sequences are compared section by section,
  without the differences of the setup (among them the last empty line the unit's shell drops)
  ([device-testing.md](docs/device-testing.md)).
- CI: every commit of a pull request needs a Signed-off-by line (ADR 0026); CI runs `tools/check.sh` itself.
- System > Network > Remote services > **Allowed** sets `net.allow` from the scope's screen (unit). The picker offers
  every network the scope is on, and Other opens the keyboard. A wrong entry is refused with a message and not
  stored. A change takes effect at once, without a restart:
  - the firewall is reloaded;
  - SCPI, VXI-11 and HiSLIP close the connections the new list leaves out, and the web remote checks every request;
  - SSH starts or stops with the list.
  The Firewall row shows the state in force (host-tested; the earlier build of the row ran on a unit).
- System > **Start OOS again**, right under Boot mode: two taps within 5 s select OOS for the next power-on once more,
  as `oos-boot-oos-again` does (it runs the same `oos-update arm`), and a dialog shows the result. With Boot mode
  Persist it only says that OOS starts anyway. One-shot users no longer need a shell for this step (host-tested; not
  yet run on a unit).
- [docs/http.md](docs/http.md), the reference of the web remote's HTTP routes and the MCP tools `scpi` and
  `screenshot` (issue #205): method, query, body, status codes, content type, limits and `net.allow` of each, and
  the mark of ADR 0055 (proposed): stable, experimental or internal. The behaviour is unchanged.
  `tools/http-coverage.py`, in the layer `ratchet` of `tools/check.sh`, fails when a route or tool has no entry or
  mark there, or an entry names a route the code does not answer.

Removed:

- Telnet. The scope no longer starts a shell without password on port 23, and System > Network > Remote services has
  no telnet switch. SSH is the only shell on the network: switch it on under Remote services, set **Allowed** to your
  network, and log in with the password from SSH settings > Show password, then add a key with `ssh-copy-id`
  ([Remote Control](wiki/Remote-Control.md), [docs/ssh.md](docs/ssh.md)). The serial console keeps its shell.
  `remote.telnet` in an older `/oos/system.conf` is ignored and no longer written. `tools/device-deploy.sh` and
  `tools/device-test.py` reach the scope over SSH only (`OOS_SHELL` is gone); a bench unit needs SSH and a key once
  ([docs/device-testing.md](docs/device-testing.md)). ADR 0054 (host-tested; not yet run on a unit).
- The native Windows build: `build-windows.ps1`, `run-windows.ps1` and the desktop window with its keyboard and mouse
  shortcuts and its file dialog. On a computer OOS runs with `oos-ui --serve` and the web remote in a browser, on
  Linux, macOS and Windows inside WSL 2 (ADR 0033). The scope is not affected.
- The frames draw path (Standard) and its switch: Acquire > Draw path is gone, the scope always draws with Batch,
  which puts every acquired frame into the picture and now holds the screen rate (issue #186, ADR 0059).
  `acq.pipeline` in an older `/oos/system.conf` is ignored and no longer written, `OOS_PIPELINE` is not read, and
  `draw_path` in an older setup is passed over. `:SYSTem:PIPeline?` answers `BATC`, `:SYSTem:PIPeline BATCh` is
  taken and changes nothing, `FRAMes` and `STANdard` are refused with -224. The status line says `pipeline Off`
  instead of `pipeline Frames` with a source other than the hardware, and System info no longer names the path
  (unit: starts in Batch, `:SYSTem:PIPeline` as above, about 29 pictures a second; the Acquire menu was checked on
  the host only).

Changed:

- The DHO802 and DHO812 count as verified ([models.md](docs/models.md) 2.1): a user installed OOS 0.1.13 on a DHO802
  from the USB stick and it started, answered SCPI and the web page (issue #19). The first install from the stock
  system now takes both models without `oos-any-model.txt`.
- Batch draw path: at 10 us/div the screen shows about 29 pictures a second with one,
  two or four channels, where it showed 14 to 19 (unit). The workers fold their maps once a screen on the little
  cores, and the frame loop swaps them in. Frames that are read and not drawn now count as dropped in `:SYSTem:STAT?`.
- System > Overclock is only in the menu with `adc.overclock = on` in `/oos/system.conf`, or while `limits.conf` already
  sets another clock: above 1.25 GHz every step boots, but records at the full rate lose samples (unit). Every step
  above 1.25 GHz is marked "(test)".
- The waveform is drawn with the Batch path (the only one, see Removed): from 100 ns to 500 us/div it draws 1.2 to
  3.4 times as many of the acquired frames, 5269 instead of 1563 a second with one channel at 100 ns/div (unit).
- system.conf: of two lines with the same key the last one wins, and `#` starts a comment only at the start of a line
  or after a space or tab, as `oos-conf` reads it.
- `trig.serial_hw`, `acq.frame0`, `zone.batch` and `mask.map.*` are also taken from the image defaults
  (/etc/oos/system.conf).
- The computer's mDNS announcer refuses queries with forward name pointers, as the scope does.
- `oos-fpgad`: a wrong FPGA version names the value read in `roll`, `selfcal` and `afg`; a bad number names its value.
  The `roll [--scan]` dry run also lists the fill pulse, sweep restart and stop writes.
- Image build: a new version in `rootfs/deps.lock` or a changed build script rebuilds wpa_supplicant, e2fsck, kexec,
  the GPU helper and Mesa by itself. Mesa comes from archive.mesa3d.org (same SHA-256), no Ubuntu source package is
  needed. Build images are made again when their Dockerfile changes.
- Build: the Rust release (`rust-toolchain.toml`, 1.100.0) and the Docker base images (by digest, in
  `tools/lib/docker.sh`) are pinned. `rustup toolchain install` in the tree installs that release, with the target for
  the scope; CI and the image build use the same one (ADR 0045).
- Card tools: `card-install.py`, `switch.py`, `sdcard-layout.py` and the image's `oos-oneshot` check the same stock
  partition-table marks, now including `recovery`.
- Docs: overclocking above 1.25 GHz loses about 5 % of the samples at the full rate (unit), so frequencies read too
  high; 1.25 GHz stays (docs/models.md 4.1). Unit profiles for `OOS_UNIT=<name>` are described in docs/models.md 4.2;
  `rootfs/unit/` is private and ignored by git.
- SCPI setup and hold (`SETUP`, `HOLD`, `SETHOLD`, `FSETUP`, `FHOLD` in `:MEASure:ITEM?`) take the data first and the
  clock second, as the tiles say (A = data, B = clock). Before, they took the clock first: a script that sends the
  clock first gets swapped results now. These are OOS items; the stock programming guide has none.
- A change of trigger type keeps the user's pulse width, pattern, levels and limits on the hardware, Live and Replay.
  The demo's starting values are set on the demo only. Slope, Runt and Window keep the lower level at or below the
  upper one; `:TRIGger:RUNT:UPPer/LOWer` refuses a threshold past the other with -224.
- Choosing a decoder protocol on Live or a Replay keeps the sources, as on the hardware. Before, they moved to the
  demo's channels.
- Touch lock has one place on the screen: the Touch lock action in the start menu, next to the other front-panel
  keys (and the TOUCH key itself). Utility > Touch, the same switch a second time, is gone.

Fixed:

- A remote client (SCPI on port 5555, VXI-11, HiSLIP) that reads its answers slowly or not at all no longer slows
  the screen: answers go out as the network takes them, and the client's next command waits until its answers are
  out. Before, such a client could hold the screen and the keys for up to 30 s per answer (#192; host tests).
- A `cal_vertical.hex` with 64-byte records (one block group, seen on a DHO804) is read at 64 bytes a record instead
  of stopping oos-ui at every start; a calibration file whose scale keys are out of order is not used, and the scope
  starts uncalibrated instead of stopping (issue #37; host tests, and the usual 56-byte file still loads on a DHO924S).
- The WLAN box of the top bar is as wide as the LAN box at every text size: at the normal size its address ran out
  of it (#23).
- SSC Freq Dev and SSC Modulation Rate are measured on the modulation (issue #196). The deviation was the span of
  single cycles, mostly their timing error (about 9,400 ppm for a 5,000 ppm test clock, now about 5,500); it is now
  the span of the rate averaged over 1/32 of the modulation period, which reads a sine 0.2 % and a triangle 3 % under
  its span. The rate was the nearest spectral bin; it is now interpolated between bins, and with fewer than four
  modulation periods in the record fitted with a sine (33 kHz with three periods read 29.3 kHz, now 33.0 kHz).
- Double pulse: Ipeak and Irrm are the turn-on peak, not the end of the inductor's ramp later in the second pulse, so
  Trr, Qrr and the diode's d/dt have values. The descriptions of Td(off), Tf and Toff name the current fall they
  measure, not a voltage rise.
- Measurements without an SI unit take no SI prefix: a ratio reads `0.498`, not `498 m`, a count `1`, not `1.00`, and
  `ppm`, `rpm` and `rpm/s` are plain decimals (`1500 rpm`, not `1.50 krpm`).
- The trigger level marker stays when the source channel is on AC coupling (#46): the scope couples ahead of
  the ADC, so the level is a level on the AC trace as drawn. Only the demo, which triggers before it takes the mean
  out, still hides it (on the unit: assumed, not yet checked).
- Eye Width no longer reads short by the picture's own spread (issue #195): a crossing without jitter lights two
  columns of the eye and read half a column of jitter, 6 % of the unit interval in a 96-column eye. That spread is
  now taken out, so a signal without jitter reads 1 UI and one with 20 ps RJ on 1 ns reads 880 ps.
- The PLL clock recovery of the eye in `oos-dsp` ends for every loop bandwidth (issue #194): one near the edge rate
  drove the recovered period to zero or below, and the clock's ticks were added until memory ran out. The scope itself
  only asks for the default bandwidth (rate / 1667), which never got there.
- The G key lights up while the generator's output is on, and the LA key while the logic analyser is on; both stayed
  dark before (contributed by halma1).
- DCC decodes the signal of a live track (contributed by halma1, tested on a layout with an ESU ECoS): a phase slip no
  longer breaks the bit stream, a 0 inside a long preamble is no longer a broken packet, and the decoders of a live
  record read the acquisition's own samples instead of the screen's, so the 58 us halves of a DCC bit survive. A
  decoder over a record of more than 262,144 points runs in the background and can show its result one record later.
- Slow time bases put about every record in the picture again (issue #220): at 1 ms/div a batch holds the frame the
  scope kept from before the arm and one more, and the first was always left out (issue #5), so only 18 of 37 records
  a second were drawn. In a batch of up to four frames that frame is now kept when its edge is at the trigger point;
  with other trigger types, and in longer batches, it is still left out (unit: 206 of 222 records at 1 ms/div).
- SCPI and the web page come up when their port was still taken at the start (by the oos-ui before, ending): the
  port is tried again every second. Before, both stayed off until the next start, while mDNS still announced them.
- Update: an image with a larger initramfs (a 48 MB package) stopped in a kernel panic at the restart into it
  ("unknown-block(0,0)"); a power cycle brought the previous build back, nothing was written. The restart now places
  the new initramfs above 1 GiB through kexec-tools, also when the device tree stays the same (unit). An update to such
  an image needs this build installed first.
- Measure in roll and scan, and on compressed deep records: the frequency, the period and the other time values of
  a slow signal read up to twice the true value now and then (25 Hz read as 50 Hz at 0.2 s/div). Their points are
  min/max pairs, and on an edge each pair spans more than the hysteresis of the edge search; the time values are now
  measured on the mean of neighbouring points. Max, Min, Pk-pk, Top and Base still come from the pairs (unit, #118).
- Colour grade drawn by the GPU: the densest pixels (a summed count from 32768 up) were left out on a driver that
  keeps `mediump` integers in 16 bits; the shaders now compute counts in `highp` (host, Mesa 26).
- Bode: the generator amplitude knob reaches 10 mVpp (it stopped at 1 Vpp).
- Measure: a burst idle, setup or hold time above 5 s (set over SCPI) steps down to 5 s instead of turning off, also
  in a measurement's own settings.
- Waveform import: a damaged file is refused with "truncated waveform" wherever a field lies past its end.
- Fast-frame load (`frame-NNN.bin`): a frame whose time step or start is not a finite number, or with fewer than two
  samples per channel, is refused, as the waveform import already refused such an `OOSW` file.
- `oos-fpgad` without a command, or with `help`, prints its usage again (it printed nothing).
- Tests no longer depend on the speed of the computer in the UI either (wall-time limits replaced).
- The expand button in the plot's corner enlarges the panel also while HDMI is on Waveform or Layout. Before, it
  only changed the density there and the panel stayed as it was (forum report). Full chosen under Density still
  keeps the panel's bars while the external display has the waveform.
- A typo in `net.allow` (`192.168.1.0/`, `2001:db8:::1`) made nft refuse the whole firewall, and the scope came up
  without one while telnet listened. Such entries are left out and logged; a ruleset nft refuses anyway closes the
  scope to everything but loopback.
- STOP (unit): the stopped record is no longer counted twice in the statistics, trend and catalog, and a change of view while
  stopped adds nothing. Clear while stopped keeps the hardware stopped (it went on acquiring and overwrote the stored
  record). RUN after STOP starts with a frame from after the RUN press.
- Deep records read as min/max pairs: Mean, RMS, Std dev and AC RMS statistics no longer count pair values while the
  reading is empty; with the LA on or three channels the measurements no longer stand still waiting for a raw read
  the hardware never makes; after a Clear a held deep measurement no longer shows the cleared record.
- The acquisition thread no longer holds the shared state while it decodes a raw window (up to ~24 MB), and the
  newest frame of a batch gets the ADC-core correction like every other record.
- Leaving a reference, Take over, Offline or SIM session brings back the live set-up from before it, whichever way it
  is left (Live, Record = With live, a channel key, a channel as trigger source, Sources). A set-up recalled during a
  session ends it and stays. Leaving the Bus trigger after a recall keeps the recalled decoder on. In Live, switching
  a channel on from Sources leaves the trigger and Run/Stop alone.
- Issue #5, stray traces (unit): frame 0 of a batch is left out in Batch draw mode too. Frame 1 is the first
  trigger after the arm, and now and then it holds a piece of older memory. With an edge trigger it is left out
  when its edge is not at the trigger point. SINGLE returned no frame from before the arm in 40 tries.
- `:REF:LOAD "/proc/kmsg"` froze the screen for good (unit). Files under /proc, /sys and /dev are refused now. So is
  any file larger than the 128 MiB import limit, before it is read.
- Waveform import (unit for the first two):
  - A CSV with more columns than reference slots is refused while it is read. It used to take gigabytes first.
  - An upload over the web page is parsed beside the frame loop: 32 MB took 6 s, and SCPI answered within 43 ms
    meanwhile.
  - A frame file (`frame-NNN.bin`) whose counts do not fit its size no longer crashes oos-ui.
- Web remote: `/update` and `/mcp` from outside `net.allow` are refused at the request head, before the body is read.
  Only one large body is read at a time.
- HiSLIP (desktop): a tiny maximum message size no longer splits a reply into one message per byte.
- The zoom window no longer overflows at extreme delays.
- The console banner and the Network page said SSH takes a provisioned key only. It takes the password or a key.
- With hardware segments recording, the DVM, the levels and the ADC core trim wait for the recording to end.
- STOP on a deep record (e.g. 10 M at 1 ms/div): the views read again as min/max pairs are drawn, while Mean, RMS,
  Std dev and the other readouts stay measured on the raw record of the STOP. Before, they turned to "----".
- Reference > Clear also removes the readouts of the cleared slots. Before, an import's Vpp, Freq, RMS and Rise rows
  stayed empty (unit).
- A `system.conf` that leaves out every decoder no longer crashes Decode > Protocol.
- Measurements: line and switching ripple without the rail's DC level on records of partial cycles; double pulse
  I_L, td_on, tr, td_off, tf, di/dt, Ipeak - I_L and Qoss with a ramping load current; high time, low time and time
  outside without noise from slow edges; Ones counts bits, not samples; setup/hold violations judged per clock edge,
  and the Setup + Hold tile says it counts violations; Eye Width@BER in seconds; Hall shaft speed and angle
  mechanical (divided by the pole pairs) and no longer stuck after a fault code at the record start.
- Decoders: MLT-3 decodes every change between its three levels (half of the ones were lost).
- Phase noise and switching dV/dt, dI/dt no longer take quadratic time on long records; a power-rail clock longer
  than the rail no longer crashes.
- Tests no longer depend on the speed of the computer (wall-time limits replaced), and the SSH key tests run in a
  checkout without `local/`.
- The power-on picture (`/etc/oos/splash.ppm`): one whose header ends inside a comment no longer ends oos-ui at the
  start; it is left out like any picture oos-ui cannot read.
- The power-on picture: one that claims a size of 2^31 bytes of pixels or more (65536 x 65536) no longer ends
  oos-ui; it is refused unless the file holds all its pixels.
- Bode with a generator on the USB port: a device that answers with transfers of no data and never ends the answer
  no longer holds the generator's thread for ever. After 16 such transfers the read fails, and the Bode page says
  that `*IDN?` failed.
- Waveform import: a CSV whose time column gives an infinite time step or start (`inf` as a time) is refused, as an
  `OOSW` file with such a time base is. It became a reference with an infinite time step.
- Mask test: a mask file whose tolerance `x` or `y` is `inf` or `NaN` is refused with "Load failed"; such a
  tolerance became the mask's margin.
- Setup recall: a `bode_sweep` line that is refused (a sweep time of 0 or `inf`, or a later value that is wrong) no
  longer leaves its first values in the Bode settings; the line changes nothing.
- Decoders: Quad-SPI no longer ends oos-ui on a CS# frame that ends where it starts (both edges between the same two
  samples) with a clock edge at that instant; such a frame holds no data.
- Update: an image whose device tree nests deeper than 64 levels is refused with a message; oos-update ended on
  one (from about 30 000 levels the stack overflowed).
- Update: an image whose device tree section (RSCE) names a table longer than the section is refused; one with
  entries of no length was read up to 2^32 times before the install went on.

## 0.1.13

Merged from the forks on GitHub (PR #7 by ichnograph, DHO804; PR #8 by W4R/wasimlhr, OOS Plus), with main since
0.1.12. Their work is credited in the commits. PR #9 to #13 (W4R/wasimlhr, topics cut from PR #8) are merged as
well: their functions were in the tree with PR #8, new from them are the Cursor B source row and the power
measurement tests. From PR #8's second round (2026-11-15) the fixes are in, its Studio layout is not.

New:

- MHO900 (MHO934, MHO954, MHO984, MHO98): a build of OOS's platform for its main board, without acquisition
  (docs/mho.md, ADR 0028): screen, touch, network, web remote, SCPI and storage with the demo signal, nothing driven on the
  acquisition board. `OOS_BOARD=mho boot/build-dev-image.sh`; the Rust crates take the feature `board-mho`. Built from
  an owner's platform probe of an MHO954; not yet started on a unit.
- MHO900 acquisition board described (docs/protocols/mho-acquisition.md, `hal/src/mho/acq.rs`, the MHO900 section of
  docs/hardware/overview.html): start-up order, register blocks, the ADCs' SPI bridge, the read-out and sample format
  (the DHO's) and how measurements get their data. Taken from how the stock MHO900 system uses the board; not yet
  verified on hardware, nothing of it is driven.
- `tools/mho-check.py`: an MHO900 owner checks these assumptions under the stock system (register reads through
  the stock tool, settings changed over SCPI, then set back one by one and read again) and attaches the report to the
  issue. The memory depth is written back as the scope takes it (`10k`, not the `1.0000E+04` its query answers).
  `--map` steps through the vertical settings, time base and trigger level and records for each what the stock system
  sets in the FPGA's configuration registers, on the GPIO lines and in the ADC bridge, for the front-end bring-up.
  `--afe` records the words the stock system sends to the front ends and the clock chip over their GPIO buses (the
  kernel's `gpio_value` trace event on those lines only, switched off again afterwards), which `--map` cannot see. A
  channel is switched on before its settings are written back: a channel that is off did not take its scale (MHO98).
  From the reports of an MHO934 (GitHub issue #248): `--afe` shows the front-end frames as channel, register and data
  (24 bits, valid at the rising clock edge, CH1 on cs3 to CH4 on cs0), lists per step the front-end registers that
  changed and ends with them as a table; it goes through every scale of CH2 to CH4 too. `--map` sets the bandwidth
  limit of each channel with all four on, `--fifty` puts every channel at 50 ohm, and the lane registers are named as
  lanes. The front-end bus and its registers are described in docs/protocols/mho-acquisition.md and
  `hal/src/mho/acq.rs` (`afe`). From `--afe` runs of an MHO954, two MHO98 and a second run of the MHO934 (issues #4 and
  #248): the front-end words repeat on a unit but differ from unit to unit, also between two MHO98 (the unit's
  calibration); the 50 ohm path (bit 13 of 0x07, range 3, a status read polled while at 50 ohm), the `a` select line
  of every channel, and the bandwidth-limit bit of each ADC lane (bit 20 + lane of 0x1004 and 0x1014) are described.
  The MHO900 build's scales start at 1 mV/div: the stock system takes 500 uV/div as 1 mV/div. `mho-check.py` (version
  5) no longer steps through 500 uV/div.
- `tools/platform-probe.sh` replaces the SoC's serial number of `/proc/cpuinfo` too, and prints small device-tree
  numbers as numbers.
- One measurement page for everything: the categories down the left (Basic, Two sources, Serial & PAM, Jitter & eye,
  Power, Motor drive, Power rails, Double pulse; under them Selected), right of them the sources and the groups, one
  open at a time, at the bottom the last tile tapped with what it measures. Basic now holds all 60 standard
  measurements with full names (Peak-to-Peak, Upper Level, Time of Maximum ...), Two sources all 17 pair variants;
  the separate All 60 / Pairs page is gone. One tap on a tile adds it, a second removes it; a tile that is on is
  filled. Selected lists what is on with Remove, Set and Clear all. Analysis > Measure in the start menu opens this
  page (with Back), as the Measure button and key do. The settings are in named groups: Sources, Measure over,
  Display, Parameters, More.
- Lists scroll by touch: the measurement page, the Results pane and the event / search / segment tables have a scroll
  bar (drag the thumb, or press the track to jump there) and follow a finger drawn over them; a press that does not
  move is still a tap. The Up / Down buttons are gone. Fixed: folding a group of the measurement page after scrolling
  left the list past its end with no way back; a list's position is now always kept in range.
- Graphics = GPU: buttons and dialog frames no longer cover their area twice (the border is drawn only where the
  fill leaves it, `Canvas::framed`), pixel for pixel the same picture. With the measurement page open and HDMI
  Layout the monitor's GPU time fell from 38.5 to 12.3 ms a frame, the frame rate rose from 25.3 to 27.4 (DHO924S,
  four channels, 1920 x 1080).
- Measurements are modules (`ui/src/measures`, docs/measurement-modules.md): a module gives its measurements' tiles
  (name, description, mark, unit, sources, category and group) and computes their values on the worker thread; one
  line registers it. The 83 analysis measurements moved into nine modules (NRZ rate, jitter & eye, power, rails,
  magnetics, motor, double pulse ...), the standard and pair measurements are placed by two more. Their values are
  bit for bit the same; every module is checked by the tests (numbers, names, places, a square wave through
  `compute`).
- Every decoder is a module (`ui/src/protocols`, docs/protocol-modules.md), the core ones too: UART, I2C, SPI, CAN,
  LIN, Parallel, C-PHY, I2S, USB, ARINC 429, MIL-STD-1553, Manchester, MLT-3, 9-bit UART, Modbus RTU/ASCII, 1-Wire,
  DS2482, SWD, JTAG, QSPI, I3C, CAN FD, FlexRay and SENT moved out of the hand-wired code. The Decode menu, the
  protocol trigger, the bus timing and the demo traffic come from the module alone; values several protocols use (baud
  rate, bits, parity, SPI mode, CAN rate ...) are shared rows. Saved setups load as before. Choosing a protocol no
  longer changes the sources of roles it doesn't have.
- Decoders can be left out of a build: every optional decoder is a Cargo feature (`dec-<file>`, all on by default),
  `OOS_DECODERS="usb dcc"` or `OOS_DECODERS_OFF="avionics"` with ui/build.sh and boot/build-dev-image.sh. The seven
  core decoders are always in. Without the optional ones the scope binary is 260 KB smaller. Suggested by rdtsc.
- Analyser pages register the same way (`ui/src/ui/analysers.rs`, docs/analyser-modules.md): the start menu, System
  > Features, the view bar and its menu, SCPI `:VIEW`, the `view` of setups, which record a page needs, computing and
  drawing ask one registry instead of eight lists. Every page is checked the same way by the tests; the pages look
  and compute as before, pixel for pixel.
- Architecture decision records in `docs/adr`, by category (code, ui-ux, hardware, system, process), with a template
  and the first fifteen records of decisions already taken.
- The screens' symbols ψ, —, ≠, θ, α, β and μ have glyphs (they showed as '?', e.g. μ before the mean in the
  statistics card); the existing glyphs of the atlases are unchanged.
- Host layout scripts (ui/tests) open menus and set values by name (`menu`, `set`, `do`, and new: `close`, `do <tile>`
  on the measurement page) instead of tapping coordinates that moved; the storage script no longer shows a path that
  differs between runs.
- Top bar: Measure, Cursor, Display and Storage only. System is the first entry of its group in the start menu, SIM is
  under Analysis there, and Load file is a row of the Reference menu (the file comes from storage on the scope, from
  the file dialog in the desktop window).
- Cursor > Cursor B source (Track mode): cursor B reads another channel or reference than cursor A (PR #10; SCPI
  had it already).
- Short time bases draw every frame they can: the frames of a screen are placed on the little cores and added as
  differences per band, the hardware thread decodes only the frames the screen takes, a time budget keeps 27 to 30
  frames a second (4 channels at 100 ns/div: 29.5 instead of 3.5). Max, Min, Pk-pk, Mean, RMS and Std dev count every
  frame drawn.
- STOP keeps the whole record in the scope's memory and reads it again for every view: zoom out to see all of it, zoom
  in or move the delay anywhere for every sample of that part.
- Acquire > ADC cores: Matched (default) takes the offset pattern of the eight interleaved ADC cores off every frame
  (spur at 156.25 MHz: -52 to -77..-80 dBc with one channel); Raw shows the words as they come. `:ACQuire:CORes`.
  Acquire says "Aliasing: above <half the rate>, Peak shows it" while the rate is below the ADC's.
- Trigger level: no mark with AC or LF reject coupling; with DC a dashed line for 1.5 s after every change.
- From PR #7 (opt-in through `/oos/system.conf` unless noted): hardware segments with trigger time stamps (Acquire >
  HW segments), hardware averaging (Acquire > HW average), the trigger status from the SCU (default on), auto set-up
  levels from the FPGA measure unit (`autoset.levels = unit`; it answered with the levels of an earlier signal on a
  DHO924S, so Auto missed a 5 MHz sine of 0.2 Vpp), hardware DVM, hardware mask and zone tests, UART/SPI/I2C hardware
  triggers (Trigger > Bus), System > AUX out (trigger out, pass/fail), live min/max compression in the FPGA, deep-memory
  measurements from raw reads, an ADC core offset trim, `:CHANnel<n>:VERNier`, auto noise reject, batch pipeline,
  core placement, arming ahead, MSI for the DMA driver.
- SSH (Dropbear, PR #7): System > Network > Remote services > SSH and SSH settings (password, trusted keys from a USB
  stick, host key); off by default and only with `net.allow` and the firewall. telnet stays as it was. Keys can also
  be built into an image or written to a card on a computer (PR #8, docs/ssh.md).
- Network (PR #7, opt-in): a LAN-only firewall and source ACL (`net.allow`), the time zone from DHCP option 100, IPv6
  with stable addresses and the services and mDNS on IPv6.
- From PR #8: SCPI answers every query (errors instead of silence) and much more of the stock command tree, `*ESR?`,
  `*OPC?` that waits, `:TFORce`, `:WAVeform:STARt/STOP`, HiSLIP on a computer; references loaded from CSV, OOS BIN and
  WFM files (Load file), an offline mode that leaves the live screen alone; many new measurements and a measurement
  catalog in tabs, copy measurements from one source to another, measurements on references; SIM, a serial-record
  simulator into reference slots; an eye diagram; Measure > Dock; a zoom-area button; Ctrl+wheel zoom; channel
  deskew; a desktop build for Windows and macOS.
- Display > Bottom bar: Cards (default) or Compact, PR #8's bar with Menu, Sources, Overlay/Stacked, time and trigger.
- Display > Monitor view: with HDMI Layout the monitor shows one of the views (Display > Views) instead of the
  panel's, a second screen with its own arrangement (asked for in the forum): the panel keeps the controls, the monitor
  shows e.g. the spectrum, the eye or four windows. Set it up by switching the panel to that view; its analyser page
  is worked out beside the panel's. Saved with a setup (`hdmi_view`), `:DISPlay:VIEW:MONitor <n>` (0: the panel's).
- Acquire > Draw path: Standard (the fast path) or Batch (PR #7's pipeline), to compare them; `:SYSTem:PIPeline`.
- System > Features: leave out what you do not use (asked for in the forum): the analyser pages (Spectrum, Eye,
  Power, Bode, Bandwidth test, Magnetic, Inverter, Double pulse), SIM, Load file, and each decoder (System > Features >
  Decoders). What is left out is gone from the start menu, the top bar and the pickers and runs nothing. A setting of
  the scope (`features.off`, `decoders.off` in `/oos/system.conf`); nothing is left out by default.
- A setup loads what it can: a line this build cannot take (a decoder it does not have, a value out of range) is left
  out and named, the decoder switched off; before, the whole setup failed.

Changed:

- Channel keys with several channels on: the first press on a channel that is not selected only selects it, so V/div
  and position act on it without its menu covering the screen; the next press opens the menu, the one after that
  switches the channel off, as before. A channel menu that is open closes when another channel is selected. A tap on
  a channel's card selects and opens the menu the same way (a tap with the menu open still closes it).
- Mean, RMS, Std dev and Area of deep records (above 1 M points, shown as min/max pairs) are measured again: the
  screen window is read raw once in a while (`meas.deep_raw`, now on by default; `meas.deep_raw = off` turns it
  off). 0.711 Vrms for a 2 Vpp sine at 10 to 125 M on the DHO924S. The reads come less often for a larger window,
  so they cost about 5 % of the records; a window above 24 MB keeps "not available". Max, Min and Pk-pk come from
  the pairs until the first raw read.
- Choosing a decoder protocol on the hardware sets its own parameters only (threshold, baud, bits ...): no channel is
  switched on and the trigger stays. The sources the protocols share stay; a role the old protocol did not have takes
  a channel that is on and no other role uses, or none. The demo keeps the sources and trigger that suit its traffic.
  Same rule as the trigger types (the forum: one setting must not change another).
- Auto keeps a memory depth you fixed (PR #7); with depth Auto it picks a short record, as before.
- Frame 0 of a hardware batch of several frames is left out: the FPGA records it before the arm, sometimes joined
  with older memory, a stray trace (issue #5). `acq.frame0 = keep` keeps it.
- With two channels at different V/div the read-path gain and offset follow the stock lane order (PR #7): the DC level
  was off by about 7 % of the offset.
- The DHCP script flushes only IPv4 addresses (the IPv6 link-local address stayed gone).
- DMA reads are at most 4 MiB each; SINGLE arms one frame per batch; STOP disarms (PR #7).
- `:ACQuire:SRATe?` and `:MDEPth?` answer the hardware's rate and depth, as the top bar shows them.
- `:ACQuire:AVERages` snaps a count the menu does not offer down to the next one (PR #8).
- Storage > Save to: Desktop is now Local, the storage directory also while a USB stick is in (on the unit
  `/tmp/oos`, in RAM). Desktop wrote to `/root/Desktop/OOS` on the unit, a RAM folder nobody looks in, and to
  `Documents\OOS\Desktop` on Windows. The Storage title names where the files go now, also with a stick in.

Fixed:

- The top bar and the Network page showed eth0's link-local address (169.254.x.x, kept when no DHCP server answered)
  instead of an address set later by DHCP or by hand; a link-local address now comes only when there is no other.
- The first record after a change of settings in a deep record (one frame per batch) could show the older memory of
  the settings before, e.g. twice the amplitude after the memory depth was changed: it is left out.
- A deep record measured from its raw window no longer shows "not available" for the time the background
  measurement takes: the last value of the same settings stays until the new one is there.
- SCPI over the raw socket answered nothing when the client closed its side after the command
  (`echo "*IDN?" | nc <scope> 5555`); the lines it sent are answered again.
- From PR #8's second round (W4R): SIM no longer overwrites a loaded reference or switches channels off; math with
  a reference as source fits its scale; setups keep how references look; references with no channel shown get a volt
  axis; the power page says why it has no numbers (no signal, no current probe, no whole cycle) instead of zeros;
  the eye of a held SIM reference is computed instead of waiting for edges; Measure > Dock docks the card again after
  it floated, a floated eye follows the placement, a card docked under the plot shows up to 8 rows a page; the
  trigger pill shows the Pattern/Duration level; Delay and Setup/Hold take their second source from a channel that is
  on; the Sources popup keeps one source on; overlapping labels of the eye, spectrum, Bode, histogram, references and
  time axis, and the floating measurement card kept clear of the corner buttons.
- Choosing a trigger type changed settings the other types share (found by a new test after eTobey's point in the
  forum): Pulse switched CH4 on and made it the source, Video set CH2 to 0.2 V/div, Setup/Hold switched CH3 on, Nth
  edge turned the slope to falling. These presets suit the demo signals only; on the hardware a trigger type now sets
  its own parameters and leaves the channels, the source, the level and the slope as they were.
- Dots mode drew min/max pairs as two dots and lost the edges of a square at slow time bases (PR #7).
- Minimum persistence flickered with the batch sizes; the picture is graded by the frames it holds (PR #7).
- Mean-type measurements are no longer computed from min/max pairs, which made them wrong (PR #7); deep records get
  them from raw reads (see Changed).
- The record path no longer takes up to 48 records in a screen, which split a batch over two screens (issue #6).
- Axis labels: enough decimals for small steps at a large delay.

## 0.1.12

Install from 0.1.7 or newer as always: the web page, System > Update, or the USB stick; then switch the scope off at
the mains, wait 30 seconds and switch it on. From 0.1.6 or older: install 0.1.7 first (see 0.1.9).

New:

- Display > Views: up to four arrangements of the screen to switch between, instead of one busy screen (asked for in
  the forum). Each keeps its windows, second pane, measurements, DVM and counter, cursors, zoom, histogram, analyser
  page, XY and full screen; channels, time base, trigger and acquisition are shared. Switch with the numbers in the
  top bar, a swipe from the left or right edge of the plot inwards, the Quick key (Next view) or
  `:DISPlay:VIEW <n>`; `:DISPlay:VIEW:COUNt`. Saved with a setup.
- System > Date and time > NTP server = DHCP: the scope asks the NTP server its DHCP lease names (option 42), on eth0
  first, else on WLAN, and `pool.ntp.org` when the lease names none. The NTP state line says which server was asked
  and where it came from, e.g. `Synced 14:30:05, 192.168.1.1 (DHCP)` or `pool.ntp.org (no DHCP)`. DHCP is the first
  entry of the picker and the default of a new settings file; a server chosen before stays. Time from NTP stays off
  by default.
- The scope by name: `http://dho924s-123456.local:8080` reaches the web remote, also with only a link-local address
  (a cable straight to a computer). oos-ui answers mDNS (RFC 6762) for `<name>.local` and announces the web remote,
  SCPI and VXI-11 for browsing (DNS-SD, RFC 6763: `_http._tcp`, `_scpi-raw._tcp`, `_vxi-11._tcp`), only the services
  that are switched on. System > Network > Remote services has two new rows: mDNS (on by default) and Name, which
  shows `<name>.local`. The name comes from the model and the serial number and can be changed in the Name picker
  (Other: the keyboard); it is also the host name the scope sends to DHCP, so a router lists it. When another host
  already has the name, the scope takes `<name>-2`. Tested on the host (macOS finds the name and the services), not yet
  on a scope.

Changed:

- Graphics (CPU or GPU) moved from Display to System: it is a setting of the scope, not of the picture.
- CH2 is teal and CH4 sky blue now (the other way round until 0.1.11), as on the colour rings of the scope's inputs
  and probes: CH1 yellow, CH2 cyan, CH3 magenta, CH4 blue. Asked for in the forum.

Fixed:

- Display > Graphics = GPU with a monitor was slower than the CPU (reported in the forum: 16 to 19 frames a second
  with four channels and HDMI Layout, the CPU 22 to 23). The GPU mixed the counts of the stretched traces itself, 16
  reads of integer textures per pixel: 36 to 41 ms for the traces of a 1920x1080 monitor alone. Now the helper first
  works out each map's LUT indices at the map's size and the monitor takes them through the GPU's own filter, one
  read per pixel: 8 to 9 ms. Panel and monitor also keep their own textures in the helper, so a monitor frame no
  longer makes the panel upload its maps whole and draw its layers again. On a DHO924S, four channels, 1920x1080:
  30 frames a second in Mirror, Waveform and Layout (were 29, 25, 25; the CPU gives 30, 30, 26), the frame loop at
  22 to 29 % of its core (CPU: 51 to 70 %). The panel's pixels are the same as before; the monitor's traces differ
  from before only at their edges.
- Tests that would have caught it: the device test measures the frame rate, the frame loop's load and the GPU's time
  per frame with Graphics = CPU and = GPU and, with a monitor, in each HDMI mode (`frame_rate_by_graphics_and_monitor`,
  run against 0.1.11's helper it fails); `gpu/test-host.sh` checks a monitor frame's cost per pixel. New for it:
  `:SYSTem:GRAPhics CPU|GPU`, and `:SYSTem:STATe?` names the graphics, the monitor and the GPU time per screen.

## 0.1.11

Install from 0.1.7 or newer as always: the web page, System > Update, or the USB stick; then switch the scope off at
the mains, wait 30 seconds and switch it on. From 0.1.6 or older: install 0.1.7 first (see 0.1.9).

New:

- Bode with an external generator on the USB-A port of the scope (USBTMC, no PC): Analysers > Bode > Connection = USB
  takes the first USBTMC instrument, shows its `*IDN?` answer or why there is none; SCPI `:BODE:GENerator "usb"`. A
  new preset for the UNI-T UTG900 (UTG932, UTG962); Rigol DG and Siglent SDG work over USB as well. Tested on the
  host with a simulated device only.
- Trigger > Coupling for the edge trigger: DC, AC, LF reject, HF reject (`:TRIGger:COUPling`). AC and LF reject take
  the DC out of the trigger path, so a level of 0 V is the zero crossing of the signal whatever its offset; HF reject
  keeps the DC and suppresses fast signals. The trace itself is not filtered.

Fixed:

- Measurements froze in Run (since 0.1.7): the measurements are made beside the frame loop, and a result was only
  taken while its record was still the one shown. In Run a new record comes nearly every frame, so every result was
  dropped; values, statistics, the trend and the counter from the record only changed after STOP. On a DHO924S the
  device test went from 10 failures to none in the tests that read measurements.
- NORMAL without a trigger: a changed trigger took up to 2 s to act (the wait for a trigger ran to its end before the
  new settings were read). The wait now ends as soon as the settings change.
- Web remote: a PNG screenshot asked for while the live view ran as JPEG could come back as JPEG bytes (11 of 20 on a
  DHO924S); each request now gets its own format. One error of the video encoder no longer switches JPEG off until a
  restart; it is tried again after a minute.
- Display: a late page flip event no longer switches the panel to SETCRTC for the rest of the session. With
  Graphics = GPU and a monitor whose buffers the GPU could not take, the monitor's picture is fresh every frame instead
  of twice a second.
- Deep memory at short time bases: above 1 M points the screen got the whole record compressed to about 625 k
  min/max points, so at 10 M and 100 ns/div about 80 of them for the screen. A sine showed as a staircase, rise time
  and other measurements were off, and only about 3 records came per second. Such a record is now read for the screen
  as a window at every sample: on a DHO924S a clean sine at 10 M and 50 M, 21 to 27 records per second.
- HDMI with Display > Graphics = GPU: the panel flashed black now and then, mostly with a menu open, and the picture
  could be broken on both screens. The panel's third display buffer and the monitor's first one shared a place in the
  GPU's list, and the monitor's frame overwrote the panel's while the GPU still drew it. On a DHO924S with a
  1920x1080 monitor panel and monitor are now steady in Mirror, Layout and Waveform.

Tests: the script commands `menu`, `set` and `do` reach menus and items by name; the mask script tests the mask again
(it tapped a top-bar button that no longer exists).

## 0.1.10

Install from 0.1.7, 0.1.8 or 0.1.9 as always: the web page, System > Update, or the USB stick; then switch the scope
off at the mains, wait 30 seconds and switch it on. From 0.1.6 or older: install 0.1.7 first (see 0.1.9).

Fixed:

- Web remote with Display > Graphics = GPU (the default): the live picture went back and forth between the current
  screen and an older one, most visibly when a menu opened or closed (and the WLAN box seemed to drop its address).
  The frame loop swapped the shown screen out to the web page, which only works when the next screen is drawn whole on
  the CPU; with the GPU the screen comes back from it only now and then. Each picture that comes back now goes to the
  web page as a copy. On a DHO924S, 120 pictures in a row while menus open and close: 86 older screens before, none
  after, about 9.5 pictures a second over WLAN.

## 0.1.9

Install from 0.1.7 or 0.1.8 as always: the web page, System > Update, or the USB stick; then switch the scope off at
the mains, wait 30 seconds and switch it on. From 0.1.6 or older: install 0.1.7 first (the device tree changes from
0.1.8 on, which only 0.1.7 and later can try before they install it), or use the USB stick. Most of this version comes
from the reports and wishes in the forum thread.

New:

- The frequency counter (Measure > DVM / counter, also in Menu > Instruments) counts in the FPGA on the unit: a
  reciprocal counter, so a 1 s gate gives 6 digits and more at any frequency (12345.600 Hz from the built-in generator,
  where the counter from the record wandered by 0.2 Hz). The gate follows the digits (0.25 s for 3, 0.5 s for 4, 1 s
  above). Frequency, period and totalize, as in the menu; signals below about 625 Hz from one whole period. SCPI:
  `:COUNter:ENABle|SOURce|MODE|NDIGits`, `:COUNter:CURRent?`, `:COUNter:TOTalize:CLEar`. docs/protocols/counter.md.
- Display > Backlight: the brightness of the panel, 10 to 100 % in steps of 5, even to the eye (the PWM goes with the
  square of the percent). A setting of the scope, `backlight` in `/oos/system.conf`.
- A channel key held for more than half a second, or a finger held as long on the channel's card, switches the channel
  between AC and DC coupling. Channel keys now act when they are let go.
- LAN without DHCP: a link-local address (169.254.x.y, from the MAC, checked on the cable) instead of the fixed
  192.168.177.64, and no address at all without a cable. A computer connected straight to the scope reaches it without
  any set-up. The top bar says `LAN · local`.
- **Experimental, please test:** Analysers > Bode, Generator = Free-running sweep. A Bode plot with a generator that
  sweeps on its own (start and stop frequency, sweep time, linear or logarithmic) and marks the start of each sweep on
  a sync output, wired to a channel (CH4 by default). OOS sets the time base and memory for one sweep, triggers once on
  the sync edge, and reads the gain over frequency from that record: a short window per frequency (about 4 periods), a
  fit of a sine that follows the sweep (`oos_dsp::bode::sweep_response`). Phase with an input channel, gain against a
  level in dBV without one. Sweeps above about 0.9 s run in scan mode (min/max data, gain only). Tested on the host
  with synthetic log and linear sweeps through a first-order low-pass (within 0.1 dB), not yet with a real generator:
  reports with a sweep generator that has a sync output are very welcome (forum thread or GitHub issue).

Fixed:

- Text size Larger: the sample rate and memory depth in the top bar ran under the Measure button with long values (625
  MSa/s · 62.5 Mpts); it now takes the smaller font or a shorter form, and the acquisition mode only shows when it fits.

## 0.1.8

Install from 0.1.7 as always: the web page, System > Update, or the USB stick. This update brings a new device tree;
0.1.7 starts it by kexec with that tree first (a trial start, as for every update), and installs it only when it
runs. From 0.1.6 or older: install 0.1.7 first, or use the USB stick (Storage > Upgrade in the stock system), which
writes it directly, without a trial start. Then switch the scope off at the mains, wait 30 seconds and switch it on.

New:

- The GPU (Mali-T860) and the video encoder are switched on in the device tree: Display > Graphics = GPU, the default,
  now draws on the GPU, and the web page's live picture can be a JPEG from the video encoder (see 0.1.7). Installed
  on a DHO924S and started cold.

## 0.1.7

Install from 0.1.6 as always: the web page, System > Update, or the USB stick; then switch the scope off at the
mains, wait 30 seconds and switch it on. The kernel changes, the device tree does not. The GPU drawing and the JPEG
live picture below are in this build, but the GPU and the video encoder are switched on by the device tree of 0.1.8:
until then the CPU draws (also with Display > Graphics = GPU) and the live picture stays a PNG.

New:

- Updates that bring another device tree get the trial start by kexec too: `oos-update` starts the new kernel with
  the new tree through kexec-tools (`kexec_load`, which takes a tree; `kexec_file_load` keeps the running one), with
  the changes the stock loader makes to the tree at every power-on (reserved memory, command line, the boot logo's
  display mode) carried over from the running tree (`hal/src/update/fdt.rs`). Before, such an update was refused
  through the web page and System > Update and needed `--new-dt` without a safety net. 0.1.8 is the first to use it.
- USB stick (Storage > Upgrade) on a card that holds OOS: a newer build on the stick is written (the builds are read
  from the images); before, the card's build was kept unless `oos-reinstall.txt` was on the stick. The same or an
  older build is kept and only selected, as before.

- The screen is laid out from its size instead of fixed positions on the 1024 x 600 panel (`ui/src/layout.rs`): top
  bar, plot, measurement rows, bottom bar, menus, dialogs, the start-up screen and the on-screen keyboard. On the panel
  everything stays where it was, pixel for pixel (`ui/tools/layout-check.sh`). On a larger screen the TIME and trigger
  cards keep their largest useful width and stand at the right edge.
- Display > HDMI > Layout: the monitor gets the whole screen laid out again at its own size (up to 1920 x 1080, a
  larger monitor scales that up), sharp, with the traces stretched from the panel's maps. It draws a second picture
  every monitor frame, about 5 to 10 ms on the unit, so the panel may get fewer frames while it is on. Mirror and
  Waveform are as before.
- System > Network > Remote services: a switch for the web remote, SCPI, VXI-11 and telnet, each next to its address
  or port (they moved there from the Network page). All on by default; a service switched off closes its port at
  once. `remote.*` in `/oos/system.conf`; rcS reads `remote.telnet` at power-on (docs/network.md, section 4).
- Display > Graphics: GPU (the new default) or CPU (as before). With GPU the Mali-T860 draws the whole picture: the CPU
  only records what is to be drawn (rectangles, text, lines, corners, images) and leaves the traces as phosphor maps;
  the GPU draws both into the display's buffer and scales the picture for a monitor (filtered, without CPU work for
  Mirror and Waveform). The frame loop takes about a third less of its core than with CPU (35 % against 53 %, four
  channels running; gpu/README.md). The image has the Panfrost driver and Mesa for it (about 8 MB more, compressed).
- Web page, Live picture format JPEG: made by the scope's video encoder (the VPU, `ui/src/vpu.rs`), about 75 KB a
  picture against 115 KB as PNG. The encoder takes the screen as it is and converts the colours itself (a kernel
  patch, `kernel/patches/0012-…`): the web thread takes 8.6 % of a slow core at 9.4 pictures a second, against 30 %
  for PNG. PNG stays the default and the format of screenshots.
- The measurements are made beside the frame loop, each channel on its own core (`Ui::measure_in_background`): four
  channels of 100 kpts took 27 ms of every frame with a new record, and the screen ran at 27 instead of 30 frames a
  second. The frame loop and the acquisition keep the two fast cores.
- Host test runs: `--size WIDTHxHEIGHT`, the script command `textsize`, and `OOS_FIXED_TIME` to stop the clock.

Fixed:

- Downloads of the web page are named by the scope's clock in its time zone (`oos-20261111-143005.png`, as files on
  the scope), not by the computer's; while the scope's clock is not set, the computer's time stays.
- Touch on the web page's picture follows the size of the picture instead of a fixed 1024 x 600.

## 0.1.6

From 0.1.1 to 0.1.5: install the package through the web page or `oos-update install`, the scope restarts by itself
(kexec); then switch it off at the mains, wait 30 seconds and switch it on. The kernel changes too (a patch for the
Ethernet PHY).

New:

- Protocol modules: a new decoder is one file in `ui/src/protocols` with a type that implements `Protocol`, and one
  line that registers it. The Decode menu (source rows named after the roles, option rows), saved setups, the protocol
  trigger, the labels on the trace and in the event table, the demo traffic of the host build and a view of its own
  all come from it. `docs/protocol-modules.md` walks through it; `ui/src/protocols/example.rs` uses every hook.
  DMX512, S/PDIF and USB PD moved into modules; their saved setups load as before.
- Display > Second pane > Bus view: a protocol module's own picture of what it decoded (a status line and columns of
  rows, for example the devices on a bus and their last state). A module may collect over the records until Clear;
  the pane opens by itself when such a protocol is chosen and no other pane is open.
- NMRA DCC decoder for model railways (contributed by Arjen Halma, pull request #3): preamble, address, data and XOR
  check on one line or on the two rails as a pair (B line, threshold 0 V); the Bus view shows the layout it controls:
  locomotives with direction, speed (14/28/128 steps) and functions, turnouts, signal aspects, and the track status,
  green while it is live, red after an emergency stop. Tested with generated packets only, not yet on a track.
- Display > Text size: Normal, Large or Larger. Large and Larger use fonts 2 and 4 pixels bigger in the top bar, the
  cards, the measurement and cursor rows, the statistics card, the menus, the keyboard, the system information and the
  other dialogs; the rows under the plot grow with them and the plot gets a little shorter. Touch targets keep their
  size, menus get wider columns. A text that would not fit (a narrow channel card with four channels on, a long label in
  the start menu, a narrow column of the results table) stays one size smaller; the figure tables of the eye / jitter
  view and the LA lane names keep the normal size. Normal looks exactly as before. Kept across restarts like the other
  preferences, and by Default set-up and Recall.
- System > Date and time: the clock from an NTP server, for a scope without a clock battery that starts in 2013. Off by
  default (then OOS sends nothing to the outside); on, it asks the server (default `pool.ntp.org`, others in the
  picker or typed in) a few seconds after a network link comes up, over Ethernet or WLAN, and then every hour; a
  failure is tried again after 15 s, 30 s, 1 min and so on up to every 15 min. The page shows the local time and the
  last sync or failure; Sync now asks at once. Own SNTP client in oos-ui, the image's busybox has no ntpd.
- Time zone: 22 common zones with their daylight saving rules, or any POSIX `TZ` string
  (`CET-1CEST,M3.5.0,M10.5.0/3`). It applies to the screen and to file names; FAT sticks get their file times in local
  time. Set the clock takes the date and time by hand.
- Once the clock is set (NTP or by hand), new screenshots, CSV, binary waveforms, logs and event tables are named by
  the local date and time (`shot-20261111-143005.png`) instead of a number.
- System > Network shows the speed of the Ethernet link. 10 Mbit retry (on by default): a link that comes up at
  10 Mbit/s gets one more autonegotiation, once per link-up and at most three times, for a report of 10 Mbit/s after
  every cold start and 100 Mbit/s after a replug. The log names the PHY registers before and the speed after. Not yet
  verified on hardware; possible causes in the kernel are in docs/network.md.
- These settings are kept in `/oos/system.conf`, apart from the setups.

Changed:

- Measure > Add item: a second tap on a measurement removes it again (before, only Clear all did).
- Choosing DMX512 or S/PDIF sets the threshold to 1.65 V; before, the threshold of the previous protocol stayed.
- Web remote and remote control no longer slow the scope's screen down. Measured on a DHO924S over Ethernet, with
  one viewer of the web remote: the screen at 30 frames a second instead of 16, and the web page at about 13 new pictures
  a second instead of 4 to 5 (two viewers: 13 each, the screen still at 30).
  - The cause of most of it: the web, SCPI and VXI-11 servers read their connections in the frame loop with a 1 ms
    timeout, which the kernel rounds up to whole timer ticks (4 to 8 ms). Every web request, and every pass of the loop
    with an SCPI connection open, stopped the screen for that long. They now read without waiting. An SCPI script
    that keeps its connection open no longer costs frames either.
  - The live picture is made in its own thread, only of a changed screen, on the slow cores of the SoC and only with
    time nothing else wants (SCHED_IDLE), at most 20 a second and at most half a core. The frame loop hands the shown
    screen over without copying it.
  - The page asks with the ETag of the picture it has, and the scope answers as soon as there is a new one (long
    poll, 304 after 2 s of a still screen): no pause between pictures, no request in vain.
  - The PNG encoder is 3.5 times faster (matches eight bytes at a time, Adler-32 in 16 lanes, CRC-32 eight bytes per
    step; the PNG is the same byte for byte), and the comparison of two screens 4 times (musl's memcmp goes byte by
    byte).
- The USB install checks the hardware, not the model name: a model counts as verified when OOS has run on a model with
  the same hardware (models that differ only in licensed bandwidth; docs/models.md 2.1). Verified now: DHO804, DHO814,
  DHO824 (a DHO804 runs OOS, user report) and DHO914S, DHO924S. A DHO804 that names itself a DHO824 in vendor.bin was
  refused before.
- A refused install says in `oos-install.log` which models are verified, what the risk is, and how to go on anyway: an
  empty file `oos-any-model.txt` on the stick next to the `.GEL` file (`--any-model` for `oos-update gel-install`).
  It used to say only that OOS had never run on the model.

Docs:

- docs/sdcard-backup.md: backing up and cloning the SD card on Windows (Win32 Disk Imager, HDD Raw Copy Tool, WinHex,
  USBImager), macOS and Linux, with what to watch out for: the whole card, never format it, verify the image, keep the
  original card.

## 0.1.5

From 0.1.1 to 0.1.4: install the package through the web page or `oos-update install`, the scope restarts by itself
(kexec); then switch it off at the mains, wait 30 seconds and switch it on.

New:

- Waveform windows: Display > Windows splits the plot into two windows side by side, two stacked, or four. Each
  channel and math channel stands in one window (chosen on the same page; a new split spreads the channels that are
  on), all on the same time base. The LA gets a window too: its lanes stand at the bottom of it (all of it when no
  channel shares it), with that window's time axis. A decoder band goes with its source channel, references stay with
  the first window. Auto set-up shares the height of each window among its channels. Zoom, XY and the analysis views
  use one window. A drag in a window moves a channel of that window. Saved in setups.
- Full screen: the button at the top right of the plot (or Display > Windows > Full screen) gives the plot the whole
  screen without the top bar and the cards; the same button goes back. Not while the touch lock is on.
- After an auto set-up a bar at the top of the waveform window, above the signal, offers four views of the trigger
  channel: about three periods, about ten periods, the rising edge, the falling edge (the edge's 10-90 % time across
  about two divisions, slope set to match). Its cross or a tap elsewhere closes it, otherwise it goes after 30 s.
- Trigger > Noise reject: 0.7 instead of 0.3 div comparator hysteresis, for all trigger types with an analog level;
  in setups and as `:TRIGger:NREJect`.
- The on-screen keyboard has arrow keys either side of Space, and a tap into the entry puts the insertion point
  there: a typo in the middle of a long Wi-Fi password is fixed without deleting everything after it. Typing and
  Delete work at the insertion point.
- The start-up screen shows the OOS version and the build at the bottom.

Changed:

- Channel bandwidth defaults to Auto (as on the stock system): the filter follows the sample rate, so the noise of slow
  time bases stays off the trigger comparator. Full stays selectable; a signal well above the Auto limit then reads
  smaller (10 MHz at 200 us/div about half). Setups saved before keep their bandwidth. Auto set-up searches at full
  bandwidth and then gives each channel its own bandwidth back (it used to leave Full).

Fixes:

- A slow signal is no longer drawn twice, once on each edge (seen after Auto with a 1 kHz sine at 500 us/div, also in
  0.1.4). With full bandwidth the noise of the signal can be larger than the trigger hysteresis, and the comparator
  then also fires on the other edge (docs/protocols/trigger.md 7); the stock system does the same with full
  bandwidth. The display and the waveform data now take the edge of the set direction nearest the hardware trigger
  point, found on the signal smoothed to one screen column with the hysteresis of the hardware.

Diagnostics:

- `:SYSTem:STATe?` ends with counts of where the fast display path found the trigger edge; `OOS_FRAME_HEADER=1` makes
  oos-ui read and log the 16-byte frame header (trigger.md 7).

## 0.1.4

From 0.1.1, 0.1.2 or 0.1.3: install the package through the web page or `oos-update install`, the scope restarts by
itself (kexec); then switch it off at the mains, wait 30 seconds and switch it on.

Fixes:

- The start-up check no longer asks for `cal_afg.hex` on models without a generator (DHO800, DHO900 without "S"). The
  warning "Calibration data" stood there on every start, also after a self-calibration, which never writes that file.
- A self-calibration with `/oos` not mounted fails with that reason. It said "saved" and wrote into the RAM of the
  initramfs, and the result was gone at the next start.
- A cold start no longer stops at "FPGA image" when the BOOT command comes before the FPGA's boot monitor can hear it
  (the factory image needs about 11 s after power-on; seven cold starts in a row on a DHO924S). When register 0x4000 shows the
  wrong image, OOS unloads the PCIe drivers, sends BOOT again and checks again, up to twice, and shows a warning on the
  start-up screen. Run on a DHO924S in four cold starts where the first BOOT was lost: the first repeat loaded the main image each time
  and the start finished (the second repeat is tested on the host only). See docs/protocols/fpga-boot.md.

Build:

- The image builds on Linux, arm64 and x86-64, not only on macOS: the kernel container brings the cross compiler on
  x86-64, `oos-hw` is built with it (it was built by the host's gcc, under a Docker image name that no longer existed),
  the initramfs container is always arm64, and the scripts no longer need `shasum`. `boot/build-dev-image.sh` refuses
  `sudo` (rustup's cargo is not on root's PATH) and says what is missing: rustup, the Rust target, arm64 containers.
- `.github/workflows/image.yml` builds the whole image on an arm64 and an x86-64 Linux runner and compares what the two
  put into it (`tools/image-manifest.py`: kernel, DTB, every file of the initramfs).

Install:

- `tools/sdcard-clone.sh fit` makes a copy of a card image for a smaller second card: the ext4 of `userdata`, the last
  partition, checked and shrunk in Docker. `write` points to it when the card is too small.

Changes:

- Web remote: the live picture is the compressed PNG (about 90 KB) instead of the 1.8 MB BMP, which made it slow on a
  10 Mbit/s link. A "Live picture format" choice (PNG, BMP) on the page switches back; the browser remembers it.

Inside:

- PNG screenshots are compressed (one fixed-Huffman deflate block, matches against the pixel to the left and the one
  above, no new crate). On the 62 stable screens of the UI gallery a picture goes from 1.84 MB to 63 to 173 KB (median
  89 KB), pixel for pixel the same; encoding takes about 3 ms on a PC (not measured on the unit yet). `/screen.png`
  answers go out from the sender thread like `/screen.bmp` (`SEND_INLINE` is 48 KB now).
- `Bar1` unmaps BAR1 when it is dropped. The mapping kept `/dev/xdma0_bypass` in use, and `rmmod xdma` failed while one
  was left.

## 0.1.3

From 0.1.1 or 0.1.2: install the package through the web page or `oos-update install`, the scope restarts by itself (kexec);
then switch it off at the mains, wait 30 seconds and switch it on.

Fixes:

- With deep memory and many edges that seldom reach the 10 % and 90 % levels, the rise and fall time search held the main
  thread for half a minute: no picture, no SCPI, no web. It stops at the neighbouring edges now.

## 0.1.2

From 0.1.1: install the package through the web page or `oos-update install`, the scope restarts by itself (kexec); then
switch it off at the mains, wait 30 seconds and switch it on. From 0.1.0: the same, the install is direct.

Fixes:

- A cold start no longer stops at "ADC data lanes" when the sync bit stays the same over the whole sweep while the ADC
  answers (seen on a DHO924S). It goes on as with any sweep without a falling edge; the checks after the eye scan decide.

Tested:

- The USB stick install ran on a DHO924S: dry run, first install over the stock `recovery`, and the run again.

Inside:

- The board is kept apart, for a port to another one (docs/porting.md): `oos_hal::dho` holds the DHO800/DHO900, the
  GUI reaches the hardware only through `board::Board` (`ui/src/board/`), and a lint test keeps it that way. No change
  in what the scope does: the register sequences are the same as in 0.1.1.
- A description per board (`hal::target`, `rootfs/board/<name>`): card layout, update target, models and limits, what
  `rcS` has to start. The GUI takes channels, generators, memory depths and couplings from the board.

## 0.1.1

From 0.1.0: install the package as before, then power-cycle the scope. From 0.1.1 on, updates start the new build by
kexec first.

Fixes:

- Protocol trigger in Normal: in roll mode the picture stood still with WAIT although data came in. Roll and scan frames
  are no longer held back, and neither are records without the decoder's input.
- Protocol trigger with Single: it waits for a record that holds the event instead of stopping at the first edge.
- System > Overclock no longer wraps from 1.25 GHz to the 2 GHz test clock on one step down, and leaves a limits.conf
  alone that it cannot read.
- The record history keeps the logic analyser data of records up to 1 M words only. With deep memory it could fill the
  scope's RAM.
- Spectrum and eye take the first channel that is on when their source is off.
- The search for the vendor.bin keys skips libraries without the code pattern, remembers a search that found nothing,
  and stays within the file on damaged headers.

- Updates: selecting OOS by hand after a cut install no longer picks the half-written image; a trial is confirmed
  only by the build that runs; images outside the loader's limits are refused.

New:

- Updates start the new build by kexec before anything is written. Only that start, once its kernel found the card,
  installs the package. A kernel that hangs before the start-up no longer needs the card taken out: power-cycle, and
  the previous build starts again. The power-on after the install is the trial start. Not for a new device tree
  (`--new-dt`). `oos-update kexec-check` loads and unloads a package's kernel without a restart.
- The USB stick install, run again, keeps a valid OOS image in `recovery` and only selects OOS: a newer build installed
  over the network stays. `oos-reinstall.txt` on the stick writes the stick's build; a damaged `recovery` gets the
  rollback image back.
- SCPI `:WAVeform:MODE RAW` reads every sample of the record in the screen window.
- OOS drives no hardware on another board: when `vendor.bin` names a model outside the DHO800/DHO900 family,
  `oos-fpgad` refuses and `oos-ui` shows the demo signal.
- `tools/platform-probe.sh` describes another Rigol model for a port, read only ([docs/porting.md](docs/porting.md)).

Measured:

- The generator's AM, FM and PM are accurate within 3 %. The earlier scatter came from the test, which read the screen
  record.
- The logic analyser loses no data at slow time bases. The gaps seen before came from the test equipment.

## 0.1.0

First public version.
