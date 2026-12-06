Interface:

- `:SYSTem:PIPeline:PICTures?` (experimental) answers how many of the screen's steps showed a new picture, kept the
  last one (because the drawing of a batch was late, or because there was nothing new), showed no waveform, and how
  long a batch took from being handed to the drawing workers until it was merged into the picture (acquisition,
  rendering and putting it on the panel are outside that time), as median and 99th percentile
  ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
