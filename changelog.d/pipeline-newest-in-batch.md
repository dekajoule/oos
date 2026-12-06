Changed:

- With channel 1 alone and dense traces, the newest record of each batch is drawn by the deposit workers together
  with its batch instead of on the frame loop (the picture before it stays on screen until their batch joins it),
  and a record STOP reads again counts as used when the screen had not seen it before ([SCPI](docs/scpi.md)).
