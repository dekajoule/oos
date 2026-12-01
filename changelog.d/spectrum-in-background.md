Changed:

- With `analysis.background = on` in `/oos/system.conf`, the live spectrum is measured on its own thread on the slower
  cores, one record at a time with the newest waiting
  in one slot, at most one per frame and at most half of one core. The frame loop no longer waits for its FFTs.
  Averaging builds up across the live records and any spectrum computed at once in between; a result of older
  settings is not shown. Auto RBW preserves averaging across one-sample record jitter. If the thread disconnects,
  the next update computes in the frame loop. This path is off by default and not yet verified on hardware.
