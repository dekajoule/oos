Fixed:

- RUN after a STOP is a new acquisition also when no setting changed: a record of the run before that arrives after
  the RUN is no longer shown as its first record, and `:RUN` then `:MEASure:ITEM?` waits for a capture of the new run
  ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
