Changed:

- Live display compression is on by default: at 1 us/div and slower, in a view that allows it (Display Auto or
  Vectors, plain edge trigger, Normal acquisition, nothing that needs every sample), the scope reads min/max pairs
  instead of every sample and keeps a higher waveform rate. Measurements still come from full records. Dots On reads
  every sample as before. `acq.compress = off` in `/oos/system.conf` switches it off
  ([live compression](docs/fork/compress.md)).
