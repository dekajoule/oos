Changed:

- A self-calibration's results are kept as one complete set in `/oos/cal`, selected only once all its files are
  written and read back: a run cut off by a power loss or a crash leaves either the calibration before it or the new
  complete set in use, never a mix of two runs. Going back to an older release uses the calibration from before the
  first set ([Self-calibration](docs/protocols/self-cal.md)).
