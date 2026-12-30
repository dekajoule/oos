Fixed:

- After a STOP or a SINGLE of a record above 1 Mpts, `:WAVeform:MODE RAW` answers the raw samples of the screen window
  also when no measurement is shown. Before, it answered the 3600 points of the screen. In the Auto sweep without a
  triggering signal the STOP waits for the record in progress, 0.1 to 0.25 s longer at most without a holdoff
  ([SCPI](wiki/SCPI-and-VXI-11.md)) (#563).
