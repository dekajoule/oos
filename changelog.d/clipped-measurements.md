Changed:

- A measurement of a clipped trace is no longer a number that looks valid: it shows `----` and SCPI answers `9.9E37`,
  as on the stock firmware. Max goes when the top is clipped, Min when the bottom is, Pk-pk when either is, Mean and
  RMS when both are, and every measurement when the trace is off the screen
  ([Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
