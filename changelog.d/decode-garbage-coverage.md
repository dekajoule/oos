Fixed:

- Decoders: tests now feed the serial, CAN and I3C decoders empty, truncated, oversized and random captures, and
  frames of each bus cut at every part of the frame or with samples flipped, and check that the packets they return
  stay bounded by the capture size.
