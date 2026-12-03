Fixed:

- In Average (in software), a screen that falls behind no longer lets the frames folded for it pile up in memory
  without a limit: beyond a bound they are left out and counted under `<no buffer>` of `:SYSTem:PIPeline:COUNt?`
  ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
