# STOP: the record on screen is the one in memory

Branch `fix/stop-exact`. Default on: the pause applies to every STOP, and so does the raw final frame of a deep record
(first only with `meas.deep_raw = on` and a measurement that wants samples, docs/fork/deep-meas.md; issue #563).

## Before

STOP never reached the acquisition thread. The UI stopped taking frames, while the thread kept arming and reading
with the last settings, so the FPGA memory behind the frozen record was overwritten at once. With raw deep
measurements the values after STOP belonged to the last raw record (up to 1 s older), not to the pair record on
screen. Upstream behaves the same: the hardware thread has no STOP state outside roll and scan (`Shared::halted`,
Single scan only).

## Now

In the acquisition thread the STOP is `StopRun` in `ui/src/board/dho/hw/stop.rs`.

- The UI publishes `Shared::hold` = stopped and a record is shown or the screen was cleared (`Source::hw_hold`, every
  step). A source started in STOP still gets its first record; a Clear in STOP keeps the thread held (it armed again
  before, overwrote the stored record and filled the queue).
- The thread, at the top of the normal batch path: with `hold` it disarms anything armed ahead, arms nothing, answers
  `final_ack` and sleeps 5 ms per pass. Roll, scan, segments, self-cal, the auto set-up levels, counter and DVM keep
  their own paths, as before. RUN or SINGLE clear `hold`; the frames queued before are dropped then, by the UI as it
  releases the hold (`Source::hw_hold`: it takes frames in the same step) and by the thread on its next pass.
- A batch already armed when STOP comes is finished and read; a wait for its trigger ends at the STOP (`hold` cuts it as
  new settings do), so a STOP in Normal without a trigger does not wait the whole `STOP_FINAL_WAIT`. Verified on the unit (2026-11-20).
- Final frame (`Ui::stop_wants_final`): every plain STOP of a normal acquisition on the hardware (not the end of
  Single or segments, not a mask stop, not a history view, not roll or scan). The request (`Stop::final_req`, counted at every RUN, so that a
  `*OPC?` taken with the STOP knows it) is the thread's to answer; the UI keeps taking records (status STOP) until `final_ack` answers it and the queue is empty, at most `STOP_FINAL_WAIT` = 3 s.
  So the record of the STOP is the newest frame the thread read, the one it reads again for the views (#24: before,
  only deep records waited, and a batch finished after the STOP was read again for the views, another acquisition
  than the one shown). When that frame is of min/max pairs, the thread reads it once more, raw (`final_replay`:
  deep window, `seq::read_raw_again`), and queues it before it answers; its measurements are made from its samples,
  and `:WAVeform:MODE RAW` answers them. This does not depend on a measurement being shown: before, a STOP without
  one left RAW with the screen's 3600 points of pairs (#563). **Verified on the unit** (DHO804, 2026-12-30, RAM build,
  inputs open, Auto, no measurement shown): RAW after the STOP held the raw window in 66 of 66 runs at 10 M to 125 M with
  1, 2 and 4 channels (build of 2026-12-22: 0 of 50). A SINGLE reads its one record raw the same way
  (`BatchRun::reads`), at its read. With a 100 kHz sine on CH1 the raw window came after 48 of 48 STOPs (Auto and Normal)
  and 16 of 16 SINGLEs, its first 1 M points one unbroken sine (same unit and day; build of 2026-12-22: 0 of 48). `*OPC?` waits for this (`OperationToken::Stop`, docs/scpi.md); when the
  time limit ends the wait unanswered, a waiting `*OPC?` is cancelled (-410). **Verified on the unit** (DHO924S,
  2026-11-20, 1 kHz square, 1 ms/div, 100 k, Normal): `:STOP;*OPC?` answered after 100 to 160 ms, and the preamble
  and the data read at once and 0.6 s later were the same record in 12 of 12 runs (main: 0 of 12); without a
  trigger (Normal, generator off) `*OPC?` answered after about 100 ms, not 3 s.
- Arming ahead (`acq.prearm`, on by default) is skipped for batches the deep measurements may replay
  (`prearm_keeps_replay`: a compressed deep record with deep measurements on) and for every record the live read takes
  only part of (`plan::partly_read`: a screen window or the compression), so the ring of the last batch stays for the
  replay and the views. Prearm's gain is at short time bases; at deep records the read takes most of the batch anyway.
  With `acq.flow` (ADR 0121, on by default since ADR 0122) batches of the live compression are armed ahead in the Auto
  sweep: a STOP that finds one reads it first and holds on the next pass, so the record and its views are read from the
  ring as without the switch; a STOP published together with new settings disarms it, and that STOP keeps the record of
  pairs without its raw final frame and views read again (the ring of the batch before is given up with the disarm).
- A STOP while such a partly read record is being recorded lets it finish: the wait for the batch ends at the STOP only
  after twice the record's length and 50 ms (`plan::hold_grace_looks`), and the record is read and stays in the ring.
  In the Auto sweep the auto trigger's time comes on top (100 to 250 ms by time base, or the holdoff, at most 1 s):
  without a triggering signal the record starts only then, and a STOP that cut that wait had no record left to read raw
  (#563).
  Before, the STOP cut that wait, the arm had already written the ring over the record before, and the views after the
  STOP found nothing to read again: 50 M stopped at 50 ns/div and zoomed out showed the 7 us of the live window (issue
  #47). **Verified on the unit** (DHO924S, 2026-11-27, 1 kHz sine, stopped at 50 ns/div, zoomed out): the whole record
  on the screen at 10 M, 50 M and 125 M in 12 of 12 runs (main: 0 of 12).
- No replay when the newest frame was already raw (rate-limited deep read, live compression), when the next batch was
  armed ahead anyway, or when anything else ran on the FPGA since the read (the read is only remembered for one
  pass). Then the record shown is the newest one already queued, measured as it is.
- Views after the STOP (`Ui::stop_replay`): a record of the STOP that holds the whole acquisition raw (every point of
  the memory, `Frame::acq`) is drawn and measured for every view from its own samples, and stays the record read out
  (#24: read again, the view was a record of another length and origin that replaced it some 90 ms after the STOP;
  verified on the unit 2026-11-20: 100 000 points at 1 ms/div stayed the record read out after the STOP, the views
  at other time bases drawn from it).
  Otherwise the thread reads the stored record again for every view (`stop_plan`),
  the first time right after the STOP. Zoomed out on a record above `LIVE_READ` (625 k points: 10 M at 1 ms/div) that
  read is the whole record through the compression, min/max pairs. Those pairs are drawn (`Stop::pic`), but the raw
  record of the STOP (`Stop::raw`: the final frame, or a raw record already shown) stays `last[0]`, the record measured
  and read out (`:WAV:MODE RAW`). Before, the pairs replaced it one step after the STOP and Mean, RMS, Std dev and AC
  RMS turned to "----" (A3 of the 2026-11-16 review). Far zoomed in the thread reads every sample of the view; that
  window becomes the record shown and measured by the Screen gate. RAW export and the Full record gate retain the
  accepted capture; the raw record of the STOP comes back with the next view read as pairs. Screen measures the part
  of the displayed raw record within the view; Full record measures the accepted capture. A
  view adds nothing to the statistics (`stop_reads_the_record_again_without_counting_it`); a time base or delay change
  clears them, as every setting does. RUN restores the accepted capture before releasing the STOP pair. The release
  is a new acquisition also with the settings unchanged: `Source::hw_hold` moves the settings stamp with it, under
  the same lock, so a record of the run before that reaches the queue after the release (the final read of the STOP,
  a batch in flight) is dropped by the thread and by the screen, not taken as the first record of the new run; a
  measurement query in RUN before the step took it (`:RUN;:MEASure:ITEM?`) waits for a capture of the new run
  (`Source::hw_request_moved`; host only, not yet verified on the unit). Clear discards it; history uses its own
  record. A view read again goes to the screen with the view and the settings stamp
  it was read for: the thread keeps it only while the STOP, the view and the stamp are still the screen's after the
  read, and the screen takes it only for the view and stamp it holds; one of an older stamp is dropped and the view
  shown is read again (`a_stop_view_read_while_the_screen_moved_on_is_not_kept`). One of the current stamp for another
  view stays until the thread replaces it, so a view left and come back to before the thread's next pass is still
  shown (`a_view_left_and_come_back_to_before_the_next_pass_is_shown`; host only, not yet verified on the unit).
  Until the record of the view shown comes, the screen draws the record it holds (`Ui::step_stopped_redraw`): the
  stopped capture itself, at its own sample times on the new time base, never a record of another acquisition (Clear
  empties it, `Ui::clear_display`; settings changed in STOP wait for RUN, so a view read under a new stamp is of the
  same record). Drawing nothing there would flash the screen empty for a pass, and a view already read under the
  stamp is not read again, so a view left and come back to would stay empty.
  A view read again is of the held acquisition, so it is drawn by the rules of the mode that acquisition was taken
  in, not by the mode now (`Taken::of` the record of the STOP, as the views of a whole record): a Peak capture below
  the full rate keeps its min/max pairs after a switch to Normal in STOP, also at fewer than two samples a point; a
  Normal capture gets no pairs it does not hold after a switch to Peak; a point-sampled capture of the software
  Average keeps its point samples after a switch to Normal, and a Normal one is not point-sampled after a switch to
  Average; a view read as an envelope or averaged by the FPGA keeps its pairs. Whether the acquisition ran at the full
  rate is the record of the STOP's (`Frame::full_rate`), not the channel set now: channels switched on in STOP do
  not take a Peak capture's pairs, and a view of a Peak acquisition at the full rate holds plain samples although its
  envelope record counted as Peak. A record read through the compression (an envelope record of the STOP: a deep
  record in Average, whose raw deep read is for Normal only) does not tell whether it was taken in Average; there the
  mode now decides the point samples, as before. Before, such a view was built with the live mode's rules. Host
  only, not yet verified on the unit.

## Host tests

- `ui/src/ui/stop_tests.rs` `stop_shows_the_final_raw_frame_of_a_deep_record`: STOP on a pair record holds the thread
  and asks for the final frame; the batch's last pair frame and the raw final frame are taken, the raw one is shown
  and measured (Mean of its samples), status STOP; later frames are not taken; RUN releases the hold; without an
  answer the STOP ends after 3 s; a shallow record's STOP holds without a request. Mutation check: without taking
  records while waiting the test fails.
- `ui/src/ui/stop_tests.rs` `stop_measures_the_final_raw_frame_while_the_views_are_drawn_from_pairs`: 10 M at
  1 ms/div, the final raw frame, then the view read as pairs: the pairs are drawn, Mean, RMS, Std dev, AC RMS and Max
  stay those of the raw frame, the count stays; zoomed in and out (pairs): same values, statistics stay cleared; far
  zoomed in (raw window): the screen gate measures that window; RAW and the full-record gate keep the capture;
  out again: the raw frame of the STOP again; RUN restores it if no new trigger arrives. Fails
  without the change: "the view read as pairs: Vavg NaN instead of 0.5".
- `ui/src/ui/stop_mode_tests.rs` `a_stop_view_read_again_keeps_the_pairs_of_the_mode_it_was_taken_in`: a deep
  record at 4 ns a sample, stopped, the mode switched, zoomed in to 500 ns/div, the view read again: a Peak capture
  in Normal stays Peak pairs, a Normal capture in Peak gets none.
  `a_stop_view_read_again_keeps_the_points_of_the_mode_it_was_taken_in`: the same at 0.4 ns a sample: an Average
  capture in Normal stays point-sampled, a Normal capture in Average keeps its pairs. Each of the four cases fails
  with the view built by the live mode ("Normal capture in Peak: peak true, pairs true").
  `a_stop_view_of_a_full_rate_peak_acquisition_holds_plain_samples`: an envelope record of a full-rate Peak
  acquisition, the view read again raw, holds no pairs (fails when the record's Peak flag is taken as it is); below
  the full rate it keeps them; a one-channel Peak capture keeps them after the other channels are switched on in
  STOP (fails when the full rate is judged by the channel set now).
  `a_stop_view_of_an_envelope_record_takes_the_points_of_the_mode_now`: an Average capture whose record of the STOP
  is an envelope, read again raw, is point-sampled in Average and not in Normal (fails when the envelope record's
  missing point samples are taken as the acquisition's).
- `ui/src/ui/stop_tests.rs` `clear_in_stop_keeps_the_hardware_held`: started in STOP, not held until the first record;
  held after a Clear in STOP; RUN releases it.
- `ui/src/ui/stop_tests.rs` `run_after_stop_takes_no_frame_from_before`: a frame queued in STOP (the batch in
  progress) is not the first record of the next RUN; the first frame after the RUN is.
- `ui/src/wave/identity_tests.rs` `a_run_with_unchanged_settings_takes_no_record_of_the_run_before`: STOP and RUN
  with nothing changed; the RUN publishes a stamp of its own with the release, a record of the run before queued
  after it is not shown, the first one of the new run is.
- `ui/src/wave/identity_tests.rs` `a_query_after_a_run_with_unchanged_settings_waits_for_a_capture_of_the_run`:
  `:RUN;:MEASure:ITEM?` after such a STOP parks until a record of the new run comes, then answers it.
- `ui/src/board/dho/hw/stop_tests.rs` `a_final_read_ended_after_a_run_with_unchanged_settings_or_a_clear_is_not_queued`:
  the production loop on the simulated unit; while the thread reads the STOP's newest frame once more raw, the screen
  releases the hold with the same settings, or clears; that frame is not queued, and the read answers the STOP it was
  made for.
- `ui/src/board/dho/hw/tests.rs` `final_replay_at_stop`: replay only for a compressed deep batch whose newest frame is not
  raw, nothing armed ahead, with or without deep measurements; with prearm on, such a batch is not armed ahead, so the replay
  stays possible; prearm stays for shallow records and without deep measurements.

## On-unit verification

1. Baseline any depth: RUN, STOP, RUN, SINGLE, STOP at 1 us/div and 1 ms/div. Picture freezes at STOP, resumes at
   RUN; SINGLE still takes the first trigger after the press. CPU of oos-ui in STOP drops (`top -d 1`): nothing is
   read any more.
2. Settings in STOP (V/div, time base, delay): as before (the record is redrawn, no new acquisition).
3. `meas.deep_raw = on`, 10 M at 1 ms/div, probe comp on CH1, Vavg and Vrms on. STOP: within a fraction of a second
   the values belong to the record shown: `:WAV:MODE RAW;:WAV:DATA?` over the screen, mean computed on the host,
   equal to Vavg. Repeat 10 times at different moments.
   Then the views (A3): 10 M at 1 ms/div, generator 1 kHz square or sine on CH1, Vavg, Vrms, Std dev and AC RMS on
   the list, Measure statistics on, Screen gate. RUN a few seconds, STOP, note the values and the count. Wait 2 s:
   the values and the count stay (no "----"), the picture stays the whole record. Time base to 500 us and 200 us/div
   and back to 1 ms/div: the values stay valid at every view (at 1 ms/div equal to those at the STOP), the
   statistics are cleared by the change and the count stays 0 while nothing else changes. 10 us/div (a raw window):
   values of that window; back to 1 ms/div: the values of the STOP again. Then `Full record`: values of the whole
   record. RUN: the values update again.
4. Normal trigger without a signal, STOP: the STOP completes within 3 s (log: no error), RUN works again.
5. `acq.prearm = on` (the unit's set-up): step 3 again, same result; wfm/s at 1 us/div unchanged against prearm without
   the deep measurements (prearm stays on there); no `disarm` errors.
6. Auto set-up, self-cal, generator changes while stopped: work as before.

## STOP/disarm correctness

The software policies and verification limits for ring ownership, STOP confirmation and recovery, request identity,
held edits and retained captures have one reference:
[acquisition-start.md](../protocols/acquisition-start.md#retained-slots-and-stop-confirmation).
Virtual-time regressions are in `ui/src/board/dho/hw/stop_tests.rs` and `ui/src/ui/stop_tests.rs`.
