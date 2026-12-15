Fixed:

- `:CALibrate:STARt` with a second parameter other than `ZERO` (such as `2,BOGUS`) or with a third parameter no longer
  starts a self-calibration without the AFE zero or with the rest ignored; it answers error -224 and nothing starts.
  The control FIFO's `selfcal` refuses a word other than `zero` and `adc` the same way
  ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
