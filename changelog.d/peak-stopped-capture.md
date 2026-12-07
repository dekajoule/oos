Fixed:

- A capture stopped in Peak detect keeps its minimum and maximum pairs when it is drawn again after a switch to
  another mode (a new delay, the zoom): a one-sample glitch keeps its full height at fast time bases too, and a capture
  stopped in Normal with fewer than two samples a point gets no pairs after a switch to Peak detect (a denser one has
  pairs by its density, in any mode).
