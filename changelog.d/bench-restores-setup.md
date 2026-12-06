Changed:

- `tools/device-bench.py` leaves the scope as it found it: it queries the settings a run changes before the first
  view and sets them again at the end, also after a failure or Ctrl-C, with the generator's output on again only if
  it was on and the generator reads back as it was; a setting it cannot restore is named in the result file and the
  run ends with 3; when the link is lost during the restore, it says so and names what was sent but not read back and
  what was not sent
  ([Device testing](docs/device-testing.md#waveform-performance)).
