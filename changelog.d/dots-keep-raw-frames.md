Fixed:

- With live compression on, Dots On reads live batches raw for records up to 1 M points, preserving sample positions
  in earlier records as well as the newest. The waveform rate can drop. Display > Dots Off or Auto (the default) keep
  compression in eligible views. Deeper records keep their deep-memory read.
