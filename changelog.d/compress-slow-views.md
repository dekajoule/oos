Changed:

- CH1 alone at 100 us/div (Auto memory depth Extended or a fixed 100 k depth) reads its records as min/max pairs of
  the played window (factor 15) instead of every sample: the batch then plays only the screen and its margins, about
  78 % of the record. One DHO924S used 351-352 records/s there against 321-323 (+9 %, two runs). 200 us/div and
  slower stay raw (cropped pairs gained nothing there on the same unit), and so do Dots On, `acq.play_window = off`
  and Auto depth Screen, where the screen fills the record ([live compression](docs/fork/compress.md)).
