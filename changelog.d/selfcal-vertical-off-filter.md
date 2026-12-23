Fixed:

- The **Vertical** item of the self-calibration measures the calibration that the bandwidth limit OFF uses with the
  OFF filter. Before, it measured that part with the 350 MHz filter. After a Vertical run, a DHO804 with the limit
  off showed its zero 0.2 to 0.4 div lower from 100 mV/div up than below; the filter is the assumed cause
  ([First Steps](wiki/First-Steps.md#self-calibration)). A new self-calibration is needed for the change to take
  effect. Not yet tried on a unit.
