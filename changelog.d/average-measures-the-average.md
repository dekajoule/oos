Fixed:

- In Average the measurements, `:WAVeform:DATA?` and a stopped picture read the average of the records' samples, as on
  the stock firmware, not the newest record: on a noisy signal Pk-pk falls as the count grows. The memory depth in
  Average is at most 1M; the menu and `:ACQuire:MDEPth?` show it
  ([Measurements and Analysers](wiki/Measurements-and-Analysers.md#average)).
