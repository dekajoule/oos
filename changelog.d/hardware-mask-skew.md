Changed:

- The opt-in hardware mask test (`mask.hw = on`) puts the trigger 6.5 samples after the record's trigger point. With
  one channel at 10k points its verdicts now agree with the software mask test at 20, 100 and 200 µs/div and 1 ms/div
  (unit); other channel sets, depths and rates are not checked yet. `:SYSTem:DEBug:MASK:MAP skew=<samples>` changes
  it. A unit blocked after a stall tries again once after 5 s
  ([Hardware mask test](docs/fork/hwmask.md#rounds-19-and-20-the-trigger-skew)).
