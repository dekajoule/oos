Changed:

- Live display compression is on by default: at 5 us/div and slower (10 us/div with two channels, 20 us/div with
  three or four), in a view that allows it (Display Auto or Vectors, plain edge trigger, Normal acquisition, nothing
  that needs every sample), the scope reads min/max pairs instead of every sample and keeps a higher waveform rate.
  Faster time bases read every sample, where compression cost waveform rate. Measurements still come from full
  records. Dots On reads every sample as before. `acq.compress = off` in `/oos/system.conf` switches it off
  ([live compression](docs/fork/compress.md)).
