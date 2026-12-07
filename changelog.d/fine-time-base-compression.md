Fixed:

- Live compression (opt-in, `acq.compress = on`): with the fine time base (for example 2.1 us/div) the trace keeps its
  detail; the compression factor follows the time/div on screen instead of the step above it, so each screen column
  again gets two min/max pairs ([live compression](docs/fork/compress.md)).
