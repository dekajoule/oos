Fixed:

- FFT gives Nyquist its correct amplitude, reports finite-window RBW, and rejects records with missing samples
  instead of compressing their time axis
  ([FFT definitions](docs/reference-analysis.md#fft-amplitude-and-sample-validity)).
