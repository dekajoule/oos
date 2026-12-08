Fixed:

- Trigger: with AC or LF-reject coupling a record whose only crossing of the level lies far from the hardware trigger
  point stays at that point instead of jumping to the crossing, also on the short time bases and in STOP; the raw
  window of a deep record looks for its edge near the trigger point only, which keeps the screen responsive
  ([Trigger unit](docs/protocols/trigger.md)).
