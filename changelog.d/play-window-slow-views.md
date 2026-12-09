Changed:

- Acquisition: with `acq.play_window = on` in system.conf, 1 channel at 100 us/div, 200 us/div and 1 ms/div (Auto
  memory depth) reads the record as min/max pairs of its screen part, as the fork's release v0.2.2 does, instead of
  every sample ([docs/fork/compress.md](docs/fork/compress.md)).
