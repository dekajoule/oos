Changed:

- Display: at 1 and 2 us/div with a slow square (up to about six edges on the screen) the traces are drawn in less
  time, with the same pixels: 6 to 8 % more waveforms a second at 4 channels (Normal, Peak) and about 5 % at 2
  channels, measured with a 100 kHz square and `acq.compress`, `acq.prearm` and `perf.place` on
  ([draw pipeline](docs/fork/perf-plan.md)) (unit).
