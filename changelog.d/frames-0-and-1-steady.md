Added:

- Acquisition: with `acq.frame0 = steady` in the settings a long batch keeps its frames 0 and 1 once the settings
  stand, where their edge is at the trigger point, instead of leaving them out unseen (issue #5), as the fork does;
  more of the records a second reach the picture at slow time bases (some 14 % at 1 channel 100 us/div, 9 % at 4
  channels 10 us/div expected; not yet verified on a scope, off by default)
  ([Waveforms a second](wiki/First-Steps.md#waveforms-a-second)).
