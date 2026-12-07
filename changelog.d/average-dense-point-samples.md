Fixed:

- Average (in software) draws a thin trace where the record holds several samples a screen point, from about 1 us/div
  at Auto depth: each point is the sample at its place, as on the stock firmware, so its noise falls with the count.
  Before, the points were the minimum and maximum of their samples, and the average stayed a band as wide as the noise.
  A signal faster than half the points' rate aliases in Average, as on the stock firmware
  ([Measurements and Analysers](wiki/Measurements-and-Analysers.md#average)).
