Fixed:

- STOP: a stopped deep record is drawn by the acquisition mode it was taken in also after zooming, when the mode was
  changed in STOP: a Peak capture below the full sample rate keeps its minimum/maximum pairs after a switch to
  Normal, a Normal capture gets no pairs after a switch to Peak, and an Average capture keeps its point samples
  after a switch to Normal, except a record read through the compression, where the mode now still decides
  ([First Steps](wiki/First-Steps.md)).
