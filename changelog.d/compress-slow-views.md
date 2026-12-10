Changed:

- CH1 alone at 100 us/div and 1 or 2 channels at 200 us/div (Auto memory depth Extended or a fixed 100 k depth) read
  their records as min/max pairs of the played window (factor 15) instead of every sample: the batch then plays only
  the screen and its margins, about 78 % of the record. One DHO924S at 1 channel, 100 us/div used 354-355 records/s
  against 322 (+10 %, two runs); 200 us/div is not measured yet. 500 us/div and slower stay raw (at 1 ms/div the same
  change gained nothing and showed fewer fresh pictures), and so do Dots On, `acq.play_window = off` and Auto depth
  Screen unless the delay moves the screen 3 div or more ([live compression](docs/fork/compress.md)).
