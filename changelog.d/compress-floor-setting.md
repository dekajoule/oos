Added:

- The smallest factor from which a view is compressed (12, and 7 for large frames) can be set in `/oos/system.conf`:
  `acq.compress.k_min = N` for both, `acq.compress.k_min_large = M` for large frames, N and M from 2 to 16383. Without
  the lines nothing changes. The fork's v0.2.2 compressed from 2; the setting lets the floor be measured on a scope
  ([live compression](docs/fork/compress.md)).
