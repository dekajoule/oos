Changed:

- Display: at 1 to 5 us/div with a slower square (up to about ten edges on the screen) the traces are drawn in less
  time, with the same pixels: 4 to 9 % more waveforms a second at 4 channels (Normal, Peak, with measurements) and 4
  to 5 % at 2 channels, measured with a 100 kHz square and `acq.compress`, `acq.prearm` and `perf.place` on
  ([draw pipeline](docs/fork/perf-plan.md)) (unit).
