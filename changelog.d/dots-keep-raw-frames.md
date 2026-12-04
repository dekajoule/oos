Fixed:

- With live compression enabled, Dots On (the default) reads live batches raw for records up to 1 M points, preserving
  sample positions in earlier records as well as the newest. The waveform rate can drop. Choose Display > Dots Off
  or Auto to keep compression in eligible views. Deeper records keep their deep-memory read.
