Changed:

- With channel 1 alone and dense traces, the newest record of each batch is drawn by the deposit workers together
  with its batch instead of on the frame loop, and a record STOP reads again counts as used when the screen had not
  seen it before ([SCPI](docs/scpi.md)).
