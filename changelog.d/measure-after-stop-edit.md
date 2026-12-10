Fixed:

- `:RUN` right after a settings change made in STOP, then `:MEASure:ITEM?`, no longer answers a channel's value from
  the stopped capture of the settings before: RUN waits for a capture of the new settings, within the 3 s of the
  query's wait, else `9.9E37` ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
