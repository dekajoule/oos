Fixed:

- Mean, RMS, Std dev and Area of deep records show values where the raw window around the screen did not fit the 24 MB
  a read may take: two to four channels at 10 M and 1 ms/div, one channel at 25 M and more at 1 ms/div. The window
  is read with narrower margins now. A larger window is read less often (1 s per 2 MB, about every 12 s at 24 MB),
  so the values update that often ([deep measurements](docs/fork/deep-meas.md#two-lanes-at-10-m-narrower-margins)).
