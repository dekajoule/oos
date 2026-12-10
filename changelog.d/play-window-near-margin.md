Changed:

- A compressed batch plays less of each record: the played window keeps the screen with the software trigger's near
  window on each side instead of an eighth of a screen (at least 4096 samples). At 1 channel and 10 us/div a record
  plays 67 k of its 100 k samples instead of 78 k, and 4 channels at 10 us/div, 1 channel at 5 us/div and the
  compressed views at Auto memory depth Screen now play a crop too (95 % of the record), so more records are read a
  second. A trigger edge of such a record farther from the hardware trigger point than that window is no longer
  taken; the hardware point stands, as for a record read at the full rate. CH1 alone at 100 us/div with a large delay
  (the trigger point held at the record's start or end: 8 div at Auto memory depth Extended or 100 k, 6 div at Auto
  memory depth Screen, the like on the fine time base) now reads min/max pairs too, as without a delay
  ([live compression](docs/fork/compress.md)).
