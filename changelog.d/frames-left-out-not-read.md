Added:

- Acquisition: with `acq.read_lead = on` in the settings the two frames of a long batch that are left out unseen
  (frames 0 and 1, issue #5) are no longer played and read, so more records a second reach the picture where the read
  takes most of the step (some 9 % more at 4 channels 10 us/div, 2 to 4 % at 1 channel 10 us/div expected; not yet
  verified on a scope, off by default) ([Waveforms a second](wiki/First-Steps.md#waveforms-a-second)).
