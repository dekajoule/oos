# Testing on a unit

`tools/device-test.py` tests a running OOS over the network, with nobody at the scope. It reads the card and
the calibration but never writes them; the build under test runs from `/tmp`
(`tools/device-deploy.sh IP`, back with `--restore`). A full run of the tiers a0 to a2 takes about 17 minutes.
Most changes need only a part of it, and a measurement on real hardware is sometimes noisy. The options below keep a
run short and its verdict sound, so that it does not have to be repeated by hand.

## A typical run for a pull request

```sh
tools/device-test.py --host IP --changed origin/main --list   # which tests, and why (no scope needed)
tools/device-deploy.sh IP                                    # the build of this tree, in RAM
tools/device-test.py --host IP --changed origin/main --plan plan.txt
tools/device-deploy.sh IP --restore                          # the installed oos-ui again
```

`plan.txt` is `OOS_CAL_DIR=local/cal tools/plan-matrix.sh fpgad/target/release/oos-fpgad > plan.txt` on this
computer, with the calibration files of the same unit.

## The report, and a run without a scope

Each run writes `report.md`, `results.json`, `run.log` and the screenshots of its tests into one directory: the one
`--out DIR` names, else `device-test/<time>/` (`<time>` as `20261206-143000`). `--sim` runs the tests against
`oos-ui --serve` from `ui/target/debug` on this computer, with no scope. Without `--out` it writes to a new
`device-test/<time>-<suffix>/` with a random suffix, made for that run alone and readable by its owner only. Its
`oos-ui` listens on SCPI and web ports the system has free when the run starts (`--scpi-port` and `--web-port` name
them instead), so two simulator runs at the same time each test their own simulator and do not write into each
other's report. A run against a scope and a run with `--out` keep the plain name.

The ports are free when the run picks them, and `oos-ui` binds them a moment later. `oos-ui --serve` does not fail on
a port another program took in between: it says on stderr that the port is not available, goes on without that
listener and does not try the port again. A program that listens on 127.0.0.1 alone can even keep the port while
`oos-ui` binds it for all addresses (macOS allows both), and the run's connections to 127.0.0.1 reach that program.
So right after the start the run checks that the simulator on its ports is its own:

- `*IDN?` on the SCPI port must answer exactly as the binary itself answers it in a script (`oos-ui --script`, its
  version and build). No answer counts as a foreign one. The script's interpreter listens on a port the system picks
  (port 0: always a free one) for the half second the script runs, and has closed it before the run picks its ports;
  like any program it could take a port another run has just released, and that run's check catches it.
- The identification page on the web port (`/lxi/identification`) must name the same maker, model and firmware
  (`oos-ui <version>`), and the run's SCPI port as its only SCPI socket. An `oos-ui` lists only the SCPI listener it
  holds, so a second simulator of the same build on either port is caught too.

When the check fails, the run stops the `oos-ui` it started; where it chose a port itself it starts once more on
other free ports, and the first attempt stays in the report as `INFO` of `simulator_is_this_build`. A second failure,
or one on ports the command line named, ends the run as `FAIL` of `simulator_is_this_build`. Each row names the port
and the foreign answer, in `run.log`, `results.json` and `report.md`. Until the check has passed, the simulator gets
nothing but `*IDN?`: Ctrl-C or SIGTERM then closes the link and stops the `oos-ui` without putting the set-up back,
also in the wait for a simulator that has just started. Not caught: an `oos-ui` of the same build that holds both
ports, in practice one started on the same two named ports.

A run stopped by Ctrl-C ends with 130 and one stopped by SIGTERM with 143, as in a shell, whatever its results so far
(`device-bench.py` ends an interrupted run with 130 as well); its results do not become the known run (`--save-known`).

## SSH on a bench unit

Both tools reach the scope's shell over SSH only, with a trusted key and strict host key checking; there is no telnet
(ADR 0054). `device-test.py` needs it for its read-only commands (the fingerprint of the protected areas, the build,
the log), `device-deploy.sh` for everything. Once per unit, at the scope ([ssh.md](ssh.md), network.md 7):

1. System > Network > Remote services > **Allowed**: the prefix of the bench LAN (`192.0.2.0/24`). SSH listens only
   with an address list.
2. **SSH** on. SSH settings > State says `on: password and keys`; Show password gives the password and the host key
   fingerprint.
3. On the computer: `ssh root@IP` once, compare the fingerprint it shows with the one on the scope and answer `yes`
   (the tools refuse an unknown host key), then `ssh-copy-id root@IP` with the password. A key can also come with the
   image (`OOS_SSH_AUTHORIZED_KEYS`), from a USB stick, or be written to the card on a computer (ssh.md).
4. `ssh -o BatchMode=yes root@IP true` answers without a question: the tools work. `OOS_SSH_IDENTITY` names another
   key file, `OOS_SSH_PORT` another port.

The keys, the host key and the password stay on the data partition (`/oos/ssh`) over updates and power cycles.

## What a run from RAM does not cover

`tools/device-deploy.sh` restarts `oos-ui` with the new programs; it does not start the scope. What runs once at boot
is not reached: `oos-fpgad cold-boot` and `fpga-boot` from the installed image, the scripts of the initramfs, the
kernel, an update. A change there needs the image installed and the scope started from power off, with a person at
the unit, before the label `unit-tested` is set (ADR 0052). `tools/pr-gate.sh` names the classes: `$proven`
(the comparison proves a refactoring), `$live` (a run from RAM or more).

## Power at the bench

With a switchable outlet at the bench (ADR 0070, proposed), the start from power off needs nobody there.
`tools/bench-power.sh` switches it: `status`, `on`, `off`, and `cycle`, which turns it off for 30 s and on again. The
outlet goes into `local/bench.conf` as `OOS_POWER=shelly:HOST`, `tasmota:HOST` or `cmd:PROGRAM`. The scope to ask is
`OOS_SCOPE`, with the same SSH key and port as `tools/device-deploy.sh`. Before it cuts the power, the tool takes the
scope's update lock over SSH and holds it during the cut, so no update can begin to write. It refuses when an
`oos-update` runs, when the lock is taken, and when the scope does not answer. An install started by kexec has no SSH
and must not lose power. `--force` only cuts a scope that does not answer at all. The lock is taken with busybox's
`flock` on the scope (ADR 0092), which images up to 0.2.3 and builds of the tree before it do not have: against those
the tool refuses every cut ("the update lock of the scope is taken, or flock or the lock file is missing there"). With
it, taking the lock, the call of the outlet's `off` while it is held, and the refusal when another session holds it ran
on the unit (2026-11-29, with a stand-in outlet that switched nothing). Since then the scope's shell holds the lock
itself on a descriptor that the programs it starts do not get, so nothing they leave behind keeps it; in that form
taking the lock, the `off` while it is held, the refusal when another session holds it (both paths), the refusals when
the next power-on boots stock and the release at once ran on the unit (2026-12-01). A real outlet is not yet verified on
hardware. The lock lasts as long as the tool: its end closes the SSH session, and the scope lets the lock go at once,
also when no cut followed.

Without an outlet, `OOS_POWER=mcu` power-cycles the scope through its own Restart (ADR 0093): under the update lock, the
card brought to a clean state, then the restart frame to the front-panel MCU, which cuts the power and starts the scope
again ([board.md](protocols/board.md) 8.3: a real power cut, verified on the unit). Only `cycle` and `status` work with
it; it needs a scope that answers, of the board family `dho`. `--until-started` (with `on` or `cycle`) waits until the
scope has started and its start-up watcher has ended, prints when it went down, came up and was done and what
`oos-update` and the start-up said, and judges the start: exit 3 for a trial that failed or was rolled back, a start
that was not clean, a start-up that aborted or an update started by kexec that was not installed, so a run on the
restored older build is not taken for the new one;
`--timeout S` (default 240) ends the wait with exit 1. On the unit (2026-11-29): `cycle --until-started` took 38 s, down
at once, up after 8 s, done after 29 s; a trial start made with the same restart by hand (the dialog through the web
page) was confirmed. The watcher confirms a start once oos-ui has run stably for 20 s (`UI_STABLE_S`), so the traces are
on the screen well before `done`.
For an everyday restart `--until-up` ends there: at `ready`, when the start-up list says `end` and oos-ui runs; it
prints what oos-update and the start-up said so far (exit 3 for `abort`, a rollback or no answer) and does not wait for
the watcher's verdict, so it is not for trial starts. On the unit (2026-12-02): `cycle --until-up` took 20 s twice (down
at once, up after 8 s, ready after 12 to 13 s), against 37 s for `cycle --until-started` (done after 29 s) in the same
session. Until the watcher has judged the start, the next cut is refused ("the start-up watcher of the last start still
runs"; on the unit a `cycle` right after `--until-up` was refused with exit 2, and OOS was selected again 9 s later,
some 28 s after the kernel started), and in persist mode a power-on in that time would start stock, because OOS is
selected again only when the watcher confirms. So `--until-up` saves time when the work between two restarts takes as
long as that, as a test run does; restarts back to back wait for the watcher either way. With `on`, both waits are for a
scope that is off: one that is on but missed the first SSH try would be taken for the new start. `--wait` (an outlet's
off time) goes only with `cycle` and takes 0 to 300 s; `--force` only with `off` and `cycle`, `--timeout` only with a
wait. A wait after `cycle` needs the boot id from before the cut, else nothing is switched (`--force` aside).

What the tool says when it cannot be sure (host-tested with stand-ins; on the unit, 2026-12-01, the restart and the
next-boot check, and that a session that drops cannot stop the restart script half-way):

- Every cut also needs the next power-on to be known to boot OOS (`oos-update status` on the scope). In one-shot
  mode, the default, or after a start that was not confirmed, it boots stock, which has no SSH; a card that cannot be
  read says nothing either. Then the tool refuses ("the next power-on is not known to boot OOS"). `--to-stock` cuts
  anyway; the update lock and a running `oos-update` still refuse, and neither wait for the start can go with it.
- With `mcu`, a session that ends after the card was closed but before the scope said the frame was written gives
  "not known whether the restart was sent". The scope finishes by itself, either the restart or the card writable
  again after 3 s; the same happens to a good restart when the cut ends the session before the scope's answer
  arrives. With `--until-started` or `--until-up` the tool goes on into the wait, and the boot id tells which (no new
  start: the time runs out at `down`); without one it names the boot id from before, to compare with
  `/proc/sys/kernel/random/boot_id` on the scope. A frame that could not be written to the port, and a
  card that cannot be made writable again, are named (`/oos` then stays read-only until the next start).
- `--until-started` counts a start as done only when it saw the start-up watcher run and end, and only with an
  answer that holds the start-up's line; without one, exit 3, "the start could not be judged".
- With an outlet, the scope keeps the lock until the tool ends, or at the latest the wait plus a minute, so a bench
  computer that vanishes cannot keep it for ever.

A run of the boot class with it:

1. Dry run: `oos-update install FILE`.
2. Install: `oos-update install FILE --execute`.
3. Cold start, and wait until the start-up watcher has judged it: `tools/bench-power.sh cycle --until-started`
   (exit 0 with "confirmed (trial passed)" in its output; `oos-update status` says the same).
4. Check: `tools/device-test.py --tier a0`.

The pull request says which commit ran, and that it ran from power off.

## Only what the change can affect

`--changed BASE` takes the files the tree changes against `BASE`:
- the commits since the common ancestor;
- what is not committed yet;
- new files.

Each file is matched against the rules in `tools/device_select.py`. The first rule that matches gives its areas, and
each area names its tests. Some tests always run: identity, the fingerprint of the protected areas before and after,
the build on the unit, the kernel log, and where the generator reaches.

| A change of | runs |
|---|---|
| documents, CI, host tools, tests of the crates | the smoke tests only |
| `hal/src/dho/roll*` | roll, acquisition, register sequences |
| `hal/src/dho/la*` | logic analyser, register sequences |
| trigger, mask, zone, AUX OUT in `hal/src/dho/` | trigger, mask, register sequences |
| AFE, ADC, calibration, PLL in `hal/src/dho/` | front end, acquisition, deep record, register sequences |
| other parts of `hal/src/dho/`, `hal/` | acquisition, deep record, register sequences |
| `ui/src/board/` | acquisition, deep record, roll, trigger, front end, mask, register sequences |
| `fpgad/` | register sequences |
| SCPI, web, VXI-11, MCP | remote |
| storing, the logger | store |
| `dsp/`, measurements, decoders | measure, decode |
| the measurement code (`dsp/src/measure.rs`, the measurement paths of `ui/`) | measure, acquisition, deep record, roll, front end, generator, trigger |
| `ui/src/deepmeas.rs` | deep record, acquisition, measure |
| the mask test (`ui/src/ui/hwmask.rs`, `ui/src/scpi/mask.rs`, `dsp/src/mask.rs`) | mask, screen, remote |
| other parts of `ui/`, `gpu/` | screen, remote |
| `boot/`, `kernel/`, `rootfs/`, `hal/src/update/`, the cold boot, `Cargo.toml`/`Cargo.lock`, the test tools themselves, a file no rule knows | everything |

`--list` prints the files with their areas and the tests that would run, and stops. The changes of the last pull
requests chose between 6 tests (documents, CI) and 13 to 23 (one part of the hardware); all 91 run only when the
image, the update path, the build or the tests themselves change.

## Noise and failures that were there before

- **`--retries N`** (default 1): a test that fails runs again, up to N times. One that passes then is `FLAKY`; its
  first failure stays in the report. A test that fails every time is `FAIL` with each attempt's detail: a retry
  absorbs noise, not a fault that is always there.
- **`--known FILE`** (default `device-test/known.json`): the results of a run of main on the same unit. A failure that
  the known run has too is `KNOWN`, not a failure of the change; a difference of the register sequences and a failed
  smoke test never are. `--save-known` writes the run into that file: do it with the installed image or a build of
  main, after main changed in the hardware paths.

`FLAKY` and `KNOWN` are in the report and do not fail the run (exit code 0). A test that is `FLAKY` again and again
is a fault of its own: of the test, or of OOS. It deserves an issue, not more retries.

## The register sequences

`plan_matches_this_build` (with `--plan`) runs `plan-matrix.sh` on the unit with its calibration and compares the
output with this computer's, section by section. Three differences come from the setup and are not counted:

- where the calibration files lie;
- whether a logic probe is plugged in;
- a section that uses a calibration file one side lacks (this computer often has no `cal_afg.hex`): left out and
  named as `INFO`.

Any other difference fails the test and names the section and the first line that differs.

## When a test fails only with one build

Compare with main on the same unit, the test alone (`--only NAME`), more than once each. Deploy the build of main,
run the test, deploy the change, run it again. A test that passes with main every time and fails with the change
every time points at the change, even when the host checks see no difference: the timing on the unit is part of what
is tested.

## Waveform performance

`tools/device-bench.py` measures how fast a running OOS draws, view by view, over SCPI only: pictures a second, records
shown, acquired and dropped a second, the step and render time from `:SYSTem:STATe?`, and the time `*OPC?` and a query
take, seen from this computer. The generator's output is wired to CH1 (`--gen-ch`), the other inputs stay open; each
view starts from `*RST` with the generator's 100 kHz square of 0 to 3.3 V, settles for 6 s and is measured for 12 s.
The set `fork` holds the 18 views of the comparison with the fork yottabytesolutions/oos (#432), the set `extra` Peak
below the full rate, Average with a count of 64 and a zoom at 1 ms/div (`--list`). One run of both takes about 9
minutes; `--runs 3` shows the spread.

Each run also notes the waveform type the view drew with (`:DISPlay:TYPE?`, `display`) and the live-compression factor
of the last state line (`compress k`, `compress_k`; 1 for raw reads). Two builds whose `*RST` defaults differ draw other
work in the same view: Dots On from raw reads costs more than lines from compressed reads (measured on a unit, see [compress](fork/compress.md)). `--compare` lists such views
under the table ("Not the same work"), so their ratios are not read as a speed-up or a step back. `--display DOTS`,
`VECT` or `AUTO` sets the type after each view's `*RST`, for a like-for-like run against a build with another default;
the result names it (`"display"`), and the restore sets the user's type back with the rest.

Around the timed interval the tool also reads `:SYSTem:PIPeline:COUNt?`, `:SYSTem:PIPeline:STAGes?` and
`:SYSTem:PIPeline:PICTures?` ([docs/scpi.md](scpi.md)) and stores both readings under `pipeline` in each run. From the
payload at the end of the stages' answer it gives, over the interval, `payload_bytes_s`, `reads_s` and `records_s` (the
frames read a second), and `link_share`, the bytes against 500 MB/s: PCIe Gen1 x2 as the DHO924S negotiates it
([FPGA boot](protocols/fpga-boot.md)), after 8b/10b coding and before protocol overhead. SCPI does not tell the
negotiated link, so a build that trains Gen2 x2 has twice the capacity and its share reads twice too high against this
figure. From `:ACQuire:MDEPth?` over `:ACQuire:SRATe?` (the span of a record) and the acquired and shown records a
second it gives both blind-time estimates of the [benchmark plan](draw-pipeline-plan.md#benchmark-plan), `acq_blind` and
`shown_blind`, not clamped: below 0 the records overlap and the plan's assumption does not hold. A value the tool cannot
give is `null`, never 0, with the reason under `pipeline_errors` (one line each) and on stderr: a query the scope
refuses or answers in another format, a counter that goes back between the two readings (the levels, such as the
pictures in flight, the latency percentiles and the minimum, median and maximum of the last pictures, may fall), a
sample count or rate that changes in the interval, or a state line without its acquired or shown counter. The progress
line of each view and `--compare` show these fields next to the others, three decimals below 1; a result from before
them compares with `-` where it lacks one. They are not part of `--check`. Whether the counters answer and the figures
are plausible against `acq_s` is for a run on a unit; the tool's tests run on the host only.

Use `--triggered` to measure with Normal sweep on the same generator signal. Every repeat checks
`:TRIGger:SWEep?` at the start and end of the timed interval. Both `acquired` and `used` must advance after
settling. A missing or decreasing counter in any snapshot, a sweep other than Normal at either boundary, or a
stalled counter fails the run with the view and repeat number. Check the generator wiring and trigger settings
if acquisition stalls. With `--out`, a failed triggered repeat writes a result with `"valid": false`, complete
views under `views`, and the failed view, one-based repeat number, reason and any earlier repeats of that view
under `failure`. A setup not restored in full (below) also invalidates a triggered result. The failed run exits 1.
Successful output names the mode and its JSON adds `"mode": "triggered"`. Auto remains the default and supplies
the release baseline.

The run leaves the scope as it found it. Before the first view, before it changes anything, the tool queries every
setting a run or its `*RST` changes that a remote command can set again: per channel the display, probe, unit, coupling,
bandwidth limit, invert, scale, offset and bias, and the two switches of every channel, fine scale and the vertical
expansion reference (`:CHANnel1:EXPand`); the time base's fine switch, scale, delay, zoom (on, scale, delay), XY mode
and its Z input, expand point and Auto Roll; the acquisition type, the average count, the ADC cores and the configured
memory depth (`:SYSTem:GET? mdepth`); the trigger type, the edge source, level and slope, the coupling, holdoff, noise
reject and sweep; the display's persistence, waveform type, intensity, grid, grid brightness, grid frame and colour
grade; the selected measurements (`meas`, `meas2`, `cat`); the generator's function, duty cycle, symmetry, frequency,
amplitude, offset, modulation (depth, deviations, rate, shape, type, on or off) and output; and Run or Stop. A query the
scope refuses (a channel or generator the model lacks) is left out, and the run does not touch it. At the end, after the
last view, after a failure and after Ctrl-C, it opens a new connection (after a reply timeout the old one refuses every
read, and after a Ctrl-C during a query it holds that query's late reply) and sets those values again in a safe order:
the generator's output off first and read back, while a second Ctrl-C waits until it is, then the settings (the switches
of every channel before the scales, a probe before its scale, a scale before its offset, the main time base before the
zoom, the trigger source before its level), then Run or Stop. The generator's settings are set only once its output
reads back off; when the scope refuses to switch it off or it still reads on, they stay as the run left them and are
named as not restored, while the rest of the setup is restored. Then it reads every value back. An output that was on
goes on again last, and only when every setting of the generator was taken and reads back as it was; otherwise it stays
off and is named as not restored, so the run's waveform, or a part of it, never reaches what the output is wired to.

`*RST` at the start of each view also resets everything this list leaves out; that stays as `*RST` left it, set it
again by hand or load a saved setup. Among it:

- math, decoders, cursors, references, the measurement settings (thresholds, gating, statistics), DVM and counter,
  mask, histogram, the logic analyser, the rear AUX OUT, and the parameters of the trigger types other than Edge;
- per channel the deskew (`:CHANnel<n>:TCALibrate`, refused above 10 us/div, where the views and the restored time
  base may be) and the label (`:CHANnel<n>:LABel:SHOW`, `:CONTent`);
- the views of Display > Views (`:DISPlay:VIEW`, `:COUNt`, `:MONitor`): each view keeps a setup of its own, which
  `*RST` clears, so setting the count and the view back would show a setup that is not the user's;
- the analyser page (`:VIEW`) and its settings;
- segmented recording (`:ACQuire:SEGMents`, `:INTerval`, `:ULTRa:MAXFrame`) and the experimental hardware switches
  `:ACQuire:AVERages:HARDware` and `:ACQuire:SEGMents:HARDware`: switching them back on starts a recording, or a
  function not verified on the unit, that the user did not start;
- the generator's arbitrary waveform (`:SOURce:ARB:DATA` has no query): when the saved function is `ARB`, the tool
  names the waveform as not restored, and an output that was on stays off, since it would carry the default table.

A restore is incomplete when no new connection can be made, a command is refused, a value read back differs, or the link
drops or a second Ctrl-C stops it before every value is confirmed. The tool then names each such setting on stderr and
in the result file (`"not_restored"`: one line each, the setting, what it should be and what it reads, or what was not
confirmed), and exits 3, whatever the measurement did; set those settings by hand. When the link is lost or Ctrl-C
stops the restore, the first line says so and that the setup is only partly restored, with how many settings were
confirmed; then the generator's output, when it is not confirmed (left off although it was on, or not confirmed off,
so it may still be on); then the settings sent but not read back, and those not sent at all. A command the scope
refuses with more than one error is named once; the errors behind it are read away, so the next command and the read
back are not blamed for them. The error queue is also read empty before the snapshot, so an error left from before
does not drop a setting from it. With `--out` the result file is written however the run ends. The exit statuses of a
measuring run:

| Exit | Meaning |
|---|---|
| 0 | complete, setup restored (with `--baseline`: no step back) |
| 1 | the measurement failed (a triggered repeat, or a link error in Auto, one line `link lost: ...`) or, with `--baseline`, a step back; setup restored |
| 2 | results that cannot be compared (`--check`, `--compare`) |
| 3 | the setup is not restored in full: the lines under `not_restored` name what needs attention (a run that failed on a lost link first says `link lost: ...`) |
| 130 | interrupted with Ctrl-C; setup restored, the result is written with `"valid": false` |

It is not part of the run for a pull request. It runs when a release is prepared, before its pull request
(`tools/changelog.py --release`), with the build of main against the baseline of the board, and whenever the
maintainer asks for it, for instance to compare two builds.

```sh
tools/device-bench.py --host IP --out run.json                        # the build running now
tools/device-bench.py --host IP --triggered --out triggered.json       # require trigger delivery
tools/device-bench.py --check run.json --baseline tools/bench/dho924s.json   # exit 1 on a step back
tools/device-bench.py --compare a.json b.json                          # two runs side by side
tools/bench-builds.sh IP installed HEAD --runs 3                       # two builds, deployed one after the other
```

A step back against the baseline is fewer than 95 % of its pictures a second or 85 % of its records shown, a step over
1.3 times its own plus 1 ms, or `*OPC?` over 1.5 times plus 2 ms. A step back found before a release is fixed or named
in the release before it goes out. `--check` also counts a view or value of the baseline that the run lacks (unless
`--subset`), and refuses a run of another model (exit 2). Both `--check` and `--compare` reject invalid results
and mixed sweep modes with exit 2 before calculating threshold violations or ratios. JSON without a `mode` field
is treated as Auto. When the release run has no steps back, its numbers become the new baseline in the release's
pull request (`--runs 3`, the medians). The first release run with the tool writes the baseline.

`tools/bench-builds.sh` builds each ref (a commit, branch or tag, or `installed`) in a worktree of its own, deploys it
to RAM, measures it, restores the installed oos-ui and prints the table of the two: the comparison of two builds on
one unit, as #432 has it for 0.1.15, main and the fork.

## Picture steadiness

`tools/flicker-meter.py` puts numbers on how steadily the screen gets its pictures and, from screenshots, how steady
their brightness is, so that two builds can be compared on the same view without a camera. It only asks:
`:SYSTem:PIPeline:PICTures?` every 10 ms (`--poll`), `:SYSTem:STATe?` once a second, `*IDN?` and the setting queries of
the view at the start and the end (time base and its offset, the zoom and its scale and offset, acquisition type and
depth, sweep, the edge trigger's mode, source, level and slope, display type, persistence, waveform brightness and
colour grading, graphics, the logic analyser of a DHO900, and per channel display, scale and offset), and with `--shots
S` a screenshot (`:DISPlay:DATA?`) every S seconds. It sets nothing, and it does not read the error queue. The view is
set by hand before the run. A run is invalid, and exits 1, when a setting query answers differently at the end or the
run state of a `STATe?` answer (once a second and at the end) differs from the first. A lost link, or counters that go
back (the program started again), end the run with exit 3; the part measured is written to `--out`, marked invalid.

```sh
tools/flicker-meter.py --host IP --shots 1 --label main --out main-1.json       # 60 s of the view the screen shows
tools/flicker-meter.py --compare main-1.json fix-1.json                         # one run a side, and fix / main
tools/flicker-meter.py --compare main-*.json --against fix-*.json               # medians, lowest and highest
```

`--gate` adds a verdict line to a run, `flicker gate PASS` or `flicker gate FAIL:` with every reason, and exit 4 when a
valid run fails it; without it the exit codes are as above. It judges what the maintainer set for the steadiness gate,
from the records of the pictures, as `PICTures?` counts them (fields 9 to 18, [scpi.md](scpi.md)), and needs no
screenshots:

- the spread of the records a picture holds, over the pictures that were on time, below 1 % (standard deviation over the
  mean, from the sums of fields 16 to 18 between the first answer and the last; `ontime_records_cv` in the JSON file);
  a late picture holds the records of two batches and is left out;
- the fewest records of a picture at least 0.9 of the median (`records_min_ratio`), from fields 12 and 13 of the last
  answer: these are of the last 256 new pictures, the late ones included (a late picture has more records, so it cannot
  lower the minimum);
- fewer than 1 % of the steps late (`late` below 1 %).

At least 256 pictures must have been on time in the run, so that the minimum and the median are of pictures of the run
and the spread is judged over enough of them (at about 30 pictures a second, 10 s; the default 60 s is plenty); the
counters see only the new pictures under minimum persistence, so another persistence gives none and fails with that
reason. A failed or invalid run, a build whose answer lacks fields 16 to 18 and a figure the run does not have fail it,
each named; an invalid or failed run keeps its exit code 1 or 3. The verdict line ends with the view it judged, the
waveform type, the persistence and the sweep, because the tool sets nothing: the gate is to hold in Dots On and in Auto,
so it is run once on each, with `--label` telling them apart, and one verdict covers one view. Whether a unit meets the
thresholds is not part of the tool.

Each step of the screen is counted once by `PICTures?` ([scpi.md](scpi.md)): new, kept (late or no batch), blank or
unknown. Polled faster than the steps come (32.5 a second measured on a DHO924S with the GPU drawing, 2026-12-07;
other units and views not measured), most polls see one step or none, which gives the sequence of picture kinds. The
figures of a run, one summary line and `figures` in the JSON file:

| Figure | What it is |
|---|---|
| `flips` | the share of steps whose kind differs from the step before (new, kept, blank); a poll that saw steps of several kinds counts the fewest changes they need |
| `ambiguous` | the share of steps seen in such a mixed poll: how far `flips` is a lower bound |
| `new`, `late` | the shares of steps with a new picture, and of steps that kept the picture while a batch waited |
| `on-time pictures`, `records/picture`, `records SD` | the new pictures under minimum persistence that were on time between the first answer and the last, the mean records a picture holds, and their spread as the standard deviation over the mean (`ontime_pictures`, `ontime_records_mean`, `ontime_records_cv`); `-` from a build without fields 16 to 18 of `PICTures?` |
| `records min/median` | the fewest records over the median of the last 256 new pictures at the end of the run, late ones included (`records_min_ratio`; `records_min` and `records_median` in the file) |
| `blank/min` | blank steps a minute: a picture with no waveform between drawn ones |
| `new/s`, `new/s var` | new pictures a second, the mean and the variance over the whole seconds of the run |
| `gap p95 ms`, `gap max ms` | the time between two new pictures, to the poll's resolution: a long gap is a visible stall |
| `fps`, `step`, `render`, `present`, `gpu panel` | the mean frame rate and the 95th percentile of the smoothed times `:SYSTem:STATe?` gives once a second (`gpu panel` only while the GPU draws) |
| `light cv`, `light dev max` | with `--shots`: the light of each screenshot's trace (the sum of max(r, g, b) over its pixels), its coefficient of variation over the shots and the largest distance of a shot from the median: the brightness flicker of [fork/flicker.md](fork/flicker.md), where every step drew a new picture and the pictures differed in brightness up to two times |
| `bright cv` | the mean brightness a trace pixel, its coefficient of variation |
| `trace px cv`, `shot drops`, `shot diff` | the trace pixels of each shot, their coefficient of variation, the share of shots with less than half the median (a blank or partial picture caught), and the mean share of them that changed between two shots in a row |
| `shot polls`, `shot ms max` | the share of steps in the polls across a screenshot, left out of `flips`, `ambiguous` and the gaps; the longest screenshot query |

A trace pixel is one inside `--area` whose colour is that of a channel shown (`:CHANnel<n>:DISPlay?`): its colour,
divided by its brightest component, within 0.2 of the channel's colour (yellow, teal, pink, sky blue for CH1 to CH4),
and not darker than 16. The trace is drawn in its channel's colour with an alpha from its density over the dark plot
(`ui/src/ui/render.rs`, `trace_lut`), so a dim trace pixel keeps its colour; the grid, grey text and the badges of other
colours never count, and a trace that stays lit is counted every time. Not counted either: a trace pixel on a grid line
or where two traces overlap, whose blended colour is no channel's. Over the plot background a pixel counts from an alpha
of about 29 of 255 for CH1, 32 for CH2, 19 for CH4 and 11 for CH3; the dimmest pixel `trace_lut` draws has an alpha of
(30 + 140 x intensity) / 2, so below about 20 % (CH1) and 25 % (CH2) waveform intensity their dimmest pixels are lost.
All of this is assumed from the code and not checked on a screenshot of the unit; with colour grading (the heat palette)
no pixel counts, so the views below keep it off.

`--area` is by default the plot of the default layout without its two marker strips: from y 40, 480 px high (between the
top bar and the bottom bar, as `ui/src/ui/plot_layout.rs` places it with no measurement rows, menu, side strip or logic
analyser), from x 25 to 974. The strips are left out because they hold a channel's colour while the channel is on: at
the left the ground markers, 25 px (they end at x + 24, `draw_markers` in `ui/src/ui/render_marks.rs`), at the right the
trigger level marker in the last `MARK_W` (26) px with its value beside it, `MARK_W` + 24 px. The tool names these
numbers, and its test reads them from `ui/src` and fails when the layout changes. An area outside the picture makes
every shot unusable, which the summary line says. With another layout (measurement rows, a menu open) give `--area` by
hand.

Each screenshot is reduced to its figures when it comes, and only the trace pixels of the one before are kept. It is
taken a random 0 to 40 ms after its second, so shots a second apart do not lock to the phase of the steps and are
samples of different pictures: their spread is the spread from picture to picture. A picture that cannot be read (not
a BMP, cut short, a line instead of a block) is left out and named in `shot_errors`; the run goes on. `shot ms max`
is the longest screenshot query, as this computer timed it.

`--compare` takes one run a side, or several (`--against`): for each figure the median of each side, its lowest and
highest, and the ratio of the medians. It exits 2 when the model, the view, the run state, `--poll`, `--shots` or
`--area` differ, a run is invalid, or a side mixes builds. What the figures do not say: whether the panel showed what
the step drew (a tear or a half-drawn buffer on the panel is not seen by the counters), and the screenshot is the
picture the screen drew, not the panel's light. `flips` depends on the view: when records come slower than the steps,
every new picture is followed by kept ones, so it is compared between builds on the same view, never as an absolute. A
screenshot took about 0.2 s on the DHO924S (measured, 2026-12-07); the polls across it are left out of the order figures
(`shot polls`), the class shares and counts a second stay exact, and the work the screenshot costs the scope can lower
`fps` and raise the times: compare runs with the same `--shots`. The polls cost the scope about 100 short answers a
second.

A fixed set of views keeps runs comparable; set each by hand (or load a saved setup) and run 60 s per view, three
runs a side, with `--shots 1`:

- the brightness case of [fork/flicker.md](fork/flicker.md): the 1 kHz probe compensation signal on CH1, 100 mV/div,
  500 us/div, Auto sweep, 100k points, minimum persistence;
- the generator's square on CH1, as the bench has it: 1 channel at 1 us/div, 200 us/div and 1 ms/div, 4 channels at
  1 us/div, Peak at 100 us/div, and one view with persistence on.

Run it for a build that should change the delivery or the brightness of pictures, before and after, and put the
summary lines and the table of `--compare` into the pull request.
