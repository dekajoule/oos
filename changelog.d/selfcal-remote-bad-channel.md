Fixed:

- `:CALibrate:STARt` and the control FIFO's `selfcal` with a channel that is not a number (`CH2`, `-1`, an empty
  one) no longer start a self-calibration of all channels, which takes up to about 80 minutes; SCPI answers error
  -224 and nothing starts ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
