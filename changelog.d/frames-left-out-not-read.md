Changed:

- Acquisition: the two frames of a long batch that are left out unseen (frames 0 and 1, issue #5) are no longer played
  and read, so more records a second reach the picture where the read takes most of the step: some 9 % more at
  4 channels 10 us/div and some 2 to 4 % at 1 channel 10 us/div expected, none where the drawing is the limit
  ([Waveforms a second](wiki/First-Steps.md#waveforms-a-second)).
