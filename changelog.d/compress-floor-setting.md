Changed:

- Short records are compressed from factor 3 (before: 12), so 1 channel at about 1 us/div reads min/max pairs at
  factor 3; large frames keep 7. One DHO924S at 1 channel, 1 us/div used 7,957 records/s against 5,739 raw (unit).
  The smallest factor can be set in `/oos/system.conf`: `acq.compress.k_min = N` for both,
  `acq.compress.k_min_large = M` for large frames, N and M from 2 to 16383; `acq.compress.k_min = 12` with
  `acq.compress.k_min_large = 7` gives the old floors ([live compression](docs/fork/compress.md)).
