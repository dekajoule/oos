Changed:

- Acquisition: once the settings stand, a batch of up to 128 records keeps its frames 0 and 1 where their edge is at
  the trigger point instead of leaving them out unseen (issue #5), as the fork does: more of the records a second reach
  the picture at slow time bases (1 channel 100 us/div 390 -> 445, 4 channels 10 us/div 704 -> 754, 1 channel 10 us/div
  +3 %). `acq.frame0 = steady` in the settings does so for every batch, `acq.frame0 = drop` is the way back (unit)
  ([Waveforms a second](wiki/First-Steps.md#waveforms-a-second)).
