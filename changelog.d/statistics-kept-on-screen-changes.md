Changed:

- Measurements: the statistics stay when only the screen changes: the settings of the Display menu and its Windows page
  (persistence, intensity, grid brightness and frame, colour grade, dots, bottom bar, text size, HDMI, histogram, lower
  pane), Labels on trace, a switch to a view of the same measurements over the same stretch of the record, and the
  Bode commands over SCPI. Acquire > HW average and HW segments in the menu now start them again, as their commands did,
  and so do the settings of the eye and power pages that the jitter and power measurements read (BER, Pn low and
  high, NPJ, Notch, Highpass, Line f, Switch f)
  ([Measurements and analysers](wiki/Measurements-and-Analysers.md#statistics)).
- Bode: `:BODE:MODE` clears the points of the last sweep when the mode changes, as the menu's Mode does.
