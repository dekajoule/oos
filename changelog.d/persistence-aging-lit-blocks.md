Changed:

- Display: with a timed persistence the screen fades its picture in less time on every step: the empty parts of each
  channel's picture are passed over after one check per block of pixels instead of one per pixel, and the parts a
  trace has reached are faded without a check per pixel; the pictures are the same
  ([First Steps](wiki/First-Steps.md)).
