Changed:

- Slow time bases at Auto memory depth Extended or a fixed 100 k depth read their records as min/max pairs of the
  played window instead of every sample, as the fork's release v0.2.2 compresses them: CH1 alone at 100 us/div,
  1 or 2 channels at 200 us/div (factor 15), and 1 to 4 channels at 500 us/div, 1, 2, 5, 10 and 50 ms/div (factor
  12 or 15). The batch then plays only the screen and its margins, about 78 % of the record. Dots On,
  `acq.play_window = off` and Auto depth Screen (unless the delay moves the screen 3 div or more) keep every sample
  there, and every view that compressed before keeps its factor.
  Not yet measured on a unit ([live compression](docs/fork/compress.md)).
