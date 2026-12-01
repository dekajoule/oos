Added:

- Use `device-bench.py --triggered` to measure waveform performance in Normal sweep and require acquired and used
  records to advance in every repeat. Failed runs exit with an error and save an invalid result when `--out` is used
  ([Waveform performance](docs/device-testing.md#waveform-performance)).
