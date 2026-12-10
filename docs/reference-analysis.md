# Loaded waveforms, zoom and automatic analysis

Measure (the MEASURE key, or Analysis > Measure in the start menu) opens one
measurement page with every measurement OOS has. Its categories
run down the left:

| Category | Groups |
|---|---|
| Basic | Amplitude, Average & statistics, Timing, Edges & counts, Per cycle |
| Two sources | Delay, Phase, Skew, Setup & hold (all 17 pair variants) |
| Serial & PAM | Clock & unit interval, PAM levels |
| Jitter & eye | Jitter, Eye, Amplitude, Timing |
| Power | Input, Amplitude, Timing, Switching, Magnetics, Output, PSRR & impedance, Power factor |
| Motor drive | DQ0 transform, Shaft & efficiency |
| Power rails | Rail sequencing |
| Double pulse | Switching, Diode recovery |

Basic holds all 60 standard single-source measurements. One group of a category
is open at a time. The sources the category needs sit above the groups (Source,
Source A/B, phases, rail and input, voltage, current and gate). One tap on a tile
adds the measurement on those sources; a tile that is on is filled, and a second
tap removes it. The line at the bottom names the last tile tapped and says what
it measures. A standard measurement that is on has a Set button for its own
reference levels and parameters. The header has the gate (Screen / Full record)
and Settings; **Selected (N)** under the categories pages every measurement that
is on, with Remove, Set and Clear all.

Additional catalog rows use the Screen/Full record gate and corrected physical
source times. A bounded catalog worker reads shared immutable captures. Pending
rows say Computing; unavailable input produces an empty value. Selecting an added
result shows its calculation quality or the reason it is unavailable. Multiwire
results use the physical intersection and the slowest participating sample interval.
Records exceeding 32M points or 256 MiB of aligned buffers report a limit instead
of silently shortening the record.

NRZ Data Rate estimates the mean bit UI from transition spacing; NRZ Clock Rate
uses the recovered clock. Both show bit/s and assume one bit per symbol, rather
than PAM or C-PHY throughput. Frequency remains the inverse mean same-direction
cycle period, so a random NRZ pattern can show about one quarter of its bit rate.
This separates clock cycles from data UIs as described in the
[DPOJET measurement definitions](https://download.tek.com/manual/DPOJET-OnlineHelp%3D9%3DTraditional_US_Letter_PDF%3DEN-US_077004826.pdf).
An unrecoverable UI stays unavailable instead of falling back to cycle frequency.

SIM Rise 20-80% specifies an isolated edge before bandwidth filtering and
de-emphasis. Rise/Fall measurements use their selected 10/90 or 20/80 global
reference levels on the resulting waveform. De-emphasis, like-bit runs and the
level estimator can therefore change the measured mean. Each Rise/Fall settings
panel shows qualified transitions used versus detected midpoint transitions;
zero qualifying pairs leaves the value unavailable. OOS currently averages all
eligible transitions; DPOJET's optional preceding-one-UI-only qualification is
not implemented. These definitions do not establish PCIe compliance.

Setup files retain catalog IDs and source roles alongside existing single/pair
rows, with a shared 1024-row bound. SCPI `:MEAS:STRIP?` and `:MEAS:READOUT?`
append these as `CAT<id>,A,B,C,D,value`; pending/missing values use the existing
9.9E37 sentinel. The logger names each required source in its column. Analysis
completion, stopped reads and panning never count as another acquisition.

Load file adds a reference alongside live channels without replacing measurements,
run state or the timebase. Take over and Offline waveforms enter explicit stored-
record sessions; Live restores acquisition.
A session (Take over, Offline waveforms, a reference trigger source or SIM) ends
the same way however it is left: Live, Record = With live, a channel key, a
channel as primary trigger source or a channel switched on in Sources bring back
the live set-up from before it (channels, timebase, measurements, page), and the
channel chosen then goes on. A set-up recalled during a session ends it first and
is the one that stays. In Live, switching a channel on in Sources leaves the
trigger source and Run/Stop as they are.
Select the reference pill to focus the vertical controls, cursors and automatic
Eye action. Run, Stop and Single remain the acquisition/replay controls.

Selecting a primary trigger source preserves Run or Stop. A running scope arms
that source immediately, including a loaded reference; a stopped scope stays
stopped until Run or Single is pressed. Single remains Single across a source
change and stops after one accepted capture. Selecting a reference card only
changes editing focus, and importing a reference with live channels keeps the
live acquisition context. Use the shared Run/Stop/Single controls and choose a
reference trigger source when you want stored-record acquisition; returning the
primary trigger source to CH preserves the same running or stopped state.

The [SCPI manual](scpi.md) documents the same controls, transfer formats and
supported DHO924S-style commands alongside the OOS extensions.

## Math and decoding

Open Menu > Math, choose an operation, then choose loaded R sources for A/B.
Earlier Math channels are also available without allowing circular dependencies.
Formulas accept named references and earlier Math channels, for example
`abs(R1-R2)` or `M1+R3`. Setup files retain those selections. FFT uses the source's
native sample interval. Large computations run in one bounded background worker;
the display reports Computing while the current result is pending.

Arithmetic aligns sources by physical time over their common overlap. Its output
uses the slowest participating interval, so a slower source does not gain
resolution through interpolation. Empty/non-overlapping sources and forward Math
dependencies produce an explicit status. Convolution uses a bounded direct kernel;
very large kernels are rejected explicitly rather than freezing the sole worker.

Open Menu > Decode, choose a protocol and assign loaded references to its named
roles. Roles may mix acquired and reference data. Different intervals/origins are
aligned before decoding; packet labels, table/export, SCPI and Search share the
same physical times. Long records use a bounded background worker, with stale
results rejected after sources/settings change.

C-PHY adds **single-trio, six-wirestate** A/B/C electrical decoding. It exposes
symbols and, after a qualified preamble/SYNC, mapped 16-bit words and POST. A
capture starting mid-burst reports symbols rather than guessing word alignment.
It does not interpret CSI-2/DSI packets, merge multiple trios or implement the newer
18-wirestate coding mode. Min gap is the minimum separation of adjacent wire
levels; the initial setting is 20 mV. Symbol rate defaults to Auto; a known rate
such as 2.25 Gsym/s can be set in the decoder menu or through `:DEC:CPHY:RATE`.
The implementation follows the published
[MIPI mapper](https://www.mipi.org/sites/default/files/MIPI-DevCon-2016-Implementing-MIPI-C-PHY.pdf)
and [state/symbol explanation](https://www.mipi.org/sites/default/files/MIPI-C-PHY-Introduction-From-Basic-to-Implementation.pdf).

## Zoom and memory

Tap the corner magnifier to open/close the overview/detail view. The overview
retains the main timebase and overlaid sources; detail may use Overlay or Stacked.
Move/resize the overview selection to position the detail window. Detail dragging
moves waveform content naturally. Plain mouse wheel pans horizontally. Ctrl plus
wheel zooms the horizontal time scale around the pointer: over detail it changes
the detail scale; over the main plot or overview it changes the main timebase.
Scrolling up zooms in and scrolling down zooms out. Source vertical settings and
detail vertical magnification stay unchanged. Shift plus wheel, V controls and
vertical knobs remain available for vertical adjustments. H controls, box and
pinch also provide horizontal zoom.

The compact zoom row provides H-/H+, V-/V+, Box, Reset and Close. V controls are
display magnification and preserve physical source settings. Box remains selected
for repeated rectangles; a plain plot tap, a menu or Escape cancels it. Reset
restores the detail to its overview; Close removes detail and keeps explicit main
timebase changes. This follows the interaction structure in the official
[TekScope help](https://download.tek.com/manual/TekScope-Help-EN-US-077-1699-08_077169908.pdf).

Right-click or hold the plot and choose Fit record to recover the entire selected
reference or retained acquisition after navigating off-view. Reference fitting is
a display operation. Hardware Autoset configures live ADC channels only; in a
reference-only/SIM workspace it leaves the record unchanged and directs you to
Fit record. Mixed ADC/reference Autoset does not change reference scales/data.

Fixed memory depth retains native acquisition samples separately from the small
interpolated display record. Panning or changing time scale while stopped rebuilds
the view from that retained memory without taking a new capture or changing its
accepted trigger. The RAW waveform interface exposes native memory, including
segments outside the initial screen. A frame outside the view is retained so
navigation can return to it. Deep demo captures are prepared off-thread.

Screen measurements follow the physical visible interval while stopped; Full
record stays fixed on pan. Long reference/acquired gates run in a bounded worker.
The six basic full-frame quantities can use summaries prepared during acquisition.
Reference files retain their own interval and are not limited by ADC bandwidth.

A channel on AC coupling keeps its trigger level marker: the scope couples ahead of
the ADC, and the trigger and the trace read the same samples (assumed, trigger.md 2.4).
Only the demo hides it, because it triggers on its signals before taking the mean out. Moving
a DC trigger level shows a thin horizontal guide; loaded references retain a
meaningful absolute level regardless of an unrelated channel's AC setting.

## One-tap Eye/Jitter

Choose Auto Eye/Jitter in the analysis menu/settings. The action
uses the selected source, clears stale companion/notch settings, estimates NRZ
rate/threshold/hysteresis, opens the full Eye page with optional Side/Under panes, TIE trend, histogram,
spectrum and bathtub plots, and closes setup. Long immutable records run in a
background worker. Each job shares the selected immutable references and the
native frame, including any unselected channels in that frame. A processed
channel without a native frame still needs its own sample copy. At most one
job retains these inputs. The worker borrows samples already on the analysis
grid and aligns other inputs there. Small accepted live/SIM captures accumulate.
Large captures use completed native-record snapshots: the last result remains visible while the
next snapshot is being analyzed, and the page labels that capture explicitly.
Source or analysis-setting changes reject obsolete work. In manual and automatic analysis, a missing source or clock
is named on the page. The last plot and figures stay visible, marked Held; current remote Eye readings are unavailable
(`9.9E37`). Work in flight across the gap is discarded, so a late completion cannot replace what is shown. A clear,
a source step or a new reference during the gap drops the retained result and the notice together. A selected rail is
part of the analysis identity for automatic analysis and large records (analysed in the background, even in manual
mode). Its absence invalidates those results. Only small manual analysis can proceed without rail measurements.
Moving the pane or panning a stopped record does not manufacture new captures or repeat the full analysis. Drawing
uses a bounded raster while timing recovery retains native samples and edges.

An immutable reference's full-record Eye remains a snapshot of that file.
Replaying successive viewports does not create independent full-record BER
observations from the same samples.

Flat data, too few edges and inadequate sampling produce explicit missing/limited
results. Automatic NRZ recovery is an estimate: a PAM/C-PHY rail is not a validated
binary eye or a decoded symbol-rate measurement. Explicit rate/clock controls
remain available. Model-derived BER/jitter quantities are distinguished from
measured values; this is not a claim of DPOJET compliance equivalence.

SSH provisioning and host-key/public-key management are described in
[SSH access](ssh.md). A host build (`--serve`) does not start an SSH server.

Auto deskew aligns nearby transitions on shown sources; use a common known edge
for calibration. It preserves hidden-source corrections and native file metadata.
Clear deskew removes the calibration. Decoding and measurement alignment use the
corrected physical origins rather than modifying waveform sample values.


The NRZ data-rate row uses a robust UI estimate from qualified transition-run
lengths, rather than the mean same-polarity PRBS cycle period. It is an estimate,
not an exact implementation of every DPOJET population rule. Recovered-clock
rate is a separate result. Both assume one bit per symbol and do not report PAM
or C-PHY link throughput. The current serial SSC phase model removes its DC
component, so a local estimated rate can exceed the preset nominal value even
with DOWN selected. The PCIe-named presets are shaped NRZ test signals, not
standards-compliant PCIe traffic or compliance generators.

## FFT amplitude and sample validity

FFT amplitudes use coherent window gain. Interior positive-frequency bins have twice the two-sided power; DC and
Nyquist have their two-sided power, so alternating +1/-1 V reads 1 V RMS (0 dBV). RBW uses the finite window's
`N sum(w²) / sum(w)²`, cached with its weights; a 16-sample Hann window has ENBW 1.600 bins.
Math FFT, spectrum and distortion leave out non-finite padding at the ends of a record and reject a record with a
non-finite sample between finite ones. Removing such a gap would change sample times and shift spectral lines. These definitions are host-tested, not yet verified on hardware.

The analyser removes the record mean before searching AC lines, then adds its squared window response for display.
DC at zero has its ordinary mean-square value; its positive-frequency skirt has the interior one-sided weight.
A padded skirt can exceed the DC level and is not a separate physical AC line. Normal line search excludes that
synthetic skirt; averaging and hold searches suppress it as the DC window lobe.

Spectrum and stepped Bode retain the acquisition's raw, envelope, Peak or HiRes provenance, including in history.
Captured references and known envelope rails from imports retain that provenance. Math propagates it through
arithmetic and refuses an FFT of extrema. Files without representation metadata are assumed to contain samples.
Display min/max pairs use the retained native samples when available. Acquisition envelopes and Peak min/max are
refused with a sample-timing reason. HiRes uses its evenly spaced averaged points at their own interval; its filtering
still limits the measured bandwidth. Changing acquisition mode does not relabel an old record.
Spectrum and Results panes request native frames and eligible deep raw reads like measurements. A record that still
contains only extrema remains unavailable for FFT. Free-sweep envelopes retain amplitude-only analysis with no phase.


## Spectrum noise and integrated power

Quantitative results use the Welch power density before display detection. Channel power integrates that density
over the selected band, including partial FFT cells. DC and Nyquist have half-width cells containing their full
one-sided power. The record mean contributes to the DC cell, without integrating its synthetic display skirt.
Occupied bandwidth and adjacent-channel power use the same data. A missing density yields no integrated power.

Average mode averages linear density as well as the displayed trace. Peak detection, MaxHold and MinHold remain
visual tools: Peak does not increase integrated power; holds report quantitative data from the current record.
The reported noise floor is mean density outside DC, outside each resolved line's main lobe and outside the reach of
its side lobes (the window's side-lobe envelope) above 1 % of the floor, multiplied by actual RBW. The estimate sets
that reach itself and narrows over a few rounds. It is the band mean of the remaining noise, including unresolved
components, not side-lobe leakage; it is not a percentile calibrated for a fixed number of Welch segments. Where a
window's side lobes cover the band (Rect or Hamming under a line far over the noise), no floor under them is
visible: the floor then reads the least leaked 16 cells, an upper bound of the noise. The line search retains its conservative decile heuristic only for selecting lines.
These definitions are tested with deterministic host noise ensembles, not yet verified on hardware.

## Live spectrum cadence

The background path is **not yet verified on hardware** and stays off by default. Opt in with
`analysis.background = on` in `/oos/system.conf`. Host tests verify its scheduling and results; core placement and
its effect on the unit's frame rate remain unverified.

With that switch on, the live spectrum is measured on one background thread (`spectrum::measure`: decimation, Welch
FFTs, detector, lines at FFT resolution, the optional distortion). The frame loop folds each result into the one trace
state (`spectrum::fold`: averaging, holds, lines of the processed trace, the noise floor) and shows it. One job is out
at most; the newest record that comes meanwhile waits in one slot, replaced by any newer one, and goes when the
job is back and the budget allows, so the last record before a Stop gets its spectrum. A job starts no earlier than
one frame (1/30 s) after the last and no earlier than twice the last job's duration, so the spectrum takes at most
half of one core.
A result is dropped when the source, the settings or the averaging changed while it was out. Stopped scopes,
stored references, menu changes and SCPI compute at once and fold into the same trace state, so their results and
the live ones average together. Auto RBW keeps the trace state when trigger jitter changes the record by one sample.
If the thread disconnects, the next update computes in the frame loop. Without the thread (the default, host tests
and the demo) every update computes at once.

The live power rows use the same thread, job slot and budget (not yet verified on hardware). The frame loop copies
the record's columns, the thread computes the rows (`power_rows`, the function the frame loop uses without the
thread), and the frame loop shows them. A result is shown only while the mode, sources, reference voltage, line and
switching frequency, channel settings, deskew, reference contents and capture are unchanged and no other rows were
written since. The next record of a running acquisition is the same capture, so a result one record old is shown.
A missing source clears the readings at once. `:POWer` queries measure the record itself.
