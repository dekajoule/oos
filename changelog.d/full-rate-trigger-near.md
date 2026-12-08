Changed:

- Trigger: at the full sample rate an edge trigger looks for its edge near the hardware trigger point only, raw or
  compressed, so a record no longer jumps to a crossing of the level far from where the trigger fired, and the
  drawing spends less time a frame ([Trigger unit](docs/protocols/trigger.md)).
