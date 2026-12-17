Changed:

- Display: the trace of the short time bases (5 ns to 200 ns/div), the zoom picture and High res is drawn in less
  time, with the same pixels: about 25 to 30 % more waveforms a second at 4 channels 5 ns and 200 ns/div, 12 to 15 %
  in High res, 13 % with the zoom and about 17 % at 1 channel 5 ns/div, measured with `acq.compress`, `acq.prearm`
  and `perf.place` on ([draw pipeline, step 2](docs/draw-pipeline-plan.md)) (unit).
