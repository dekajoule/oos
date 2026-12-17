Fixed:

- Cursors: the **Track** cursor reads the mean of each minimum and maximum pair on a channel in Peak detect (live or
  stopped) and on a screen record of minimum and maximum pairs, so its readout follows the signal instead of jumping
  between the envelope edges. The Y values of the Manual cursors in time mode (`:CURSor:MANual:AYValue?` and
  `:BYValue?`) read the same way.
