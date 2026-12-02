Changed:

- The opt-in hardware mask test (`mask.hw = on`) puts the trigger 6.5 samples after the record's trigger point, so
  its verdicts agree with the software mask test from 20 µs/div to 1 ms/div; `:SYSTem:DEBug:MASK:MAP skew=<samples>`
  changes it. A unit blocked after a stall tries again once after 5 s
  ([Hardware mask test](docs/fork/hwmask.md#rounds-19-and-20-the-trigger-skew)).
