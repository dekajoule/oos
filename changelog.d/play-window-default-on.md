Changed:

- The played window of the live compression is on by default: a batch read through the compression (see "live
  compression") plays only the screen, an eighth of a screen on each side and the trigger point instead of the whole
  record, so the scope reads about a fifth less per record at 10 us/div with one channel and keeps a higher waveform
  rate (1 channel, 10 us/div: 1,149 to 1,386 records a second on a DHO924S). Samples outside that part are not read
  for those pictures; STOP, Single, measurements, segments, average, the logic analyser, zoom and records above 1 M
  points still use the whole record. `acq.play_window = off` in `/oos/system.conf` switches it off, a stored value
  stays as it is ([live compression](docs/fork/compress.md)).
