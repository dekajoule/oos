Changed:

- `:MEASure:ITEM?` answers a channel's value only from a capture of the current settings: right after a setting
  change in RUN, or with a Single armed, it waits up to 3 s for a capture of the new settings instead of answering
  the value of the one before, and a deep record's value still being computed is waited for the same way; `9.9E37`
  if none comes by then ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
