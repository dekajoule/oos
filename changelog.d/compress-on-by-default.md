Changed:

- Live display compression is on by default: at 5 us/div and slower (10 us/div with two channels, 20 us/div with
  three or four), in a view that allows it (Display Auto or Vectors, plain edge trigger, Normal acquisition, nothing
  that needs every sample), the scope reads min/max pairs instead of every sample and keeps a higher waveform rate.
  Faster time bases read every sample, where compression cost waveform rate, and so do slower ones where the record
  length, not the read, limits the rate (with Auto depth from 100 us/div with one channel, 200 us/div with two, 500
  us/div with three or four; records above 100 k points keep compressing). Measurements still come from full
  records. Dots On reads every sample as before. `acq.compress = off` in `/oos/system.conf` switches it off
  ([live compression](docs/fork/compress.md)).
