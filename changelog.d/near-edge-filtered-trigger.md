Fixed:

- Trigger: with AC or LF-reject coupling a record whose only crossing of the level lies far from the hardware trigger
  point stays at that point instead of jumping to the crossing, also on the short time bases and in STOP; the picture
  and the record of a capture look for that crossing in the same window around the point (16 screen columns), so the
  trace no longer moves when stopped. The raw window of a deep record looks for its edge near the trigger point only,
  which keeps the screen responsive; without an edge there it keeps the trigger point and counts as triggered, with DC
  coupling too (a flat source in Auto) ([Trigger unit](docs/protocols/trigger.md)).
