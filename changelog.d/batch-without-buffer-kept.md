Changed:

- A batch of records the drawing workers take is admitted and given a read-out buffer before it is read, also a
  short one at slow time bases, so its records are no longer sent to the screen's queue while the workers hold every
  buffer. A read that still finds no buffer leaves the workers' share out once, counted under `<no buffer>` of
  `:SYSTem:PIPeline:COUNt?`, and its newest record goes to the screen. Batches the workers do not take (no fast path,
  one record, the hardware average) still go through the queue ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
- The screen shows a batch whole: a picture holds the batches the workers have finished, and one still being drawn
  shows one step later. While every scan-out buffer is in use the picture holds its batches for up to eight steps.
- STOP counts the finished batches of the view it stopped at as used (in `:SYSTem:STATe?`, the measurement statistics
  and the trigger statistics) instead of leaving them out as an obsolete view.
