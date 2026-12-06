Changed:

- The frame counters of `:SYSTem:STATe?` (`acquired`, `used`, `dropped`) and `:SYSTem:PIPeline:COUNt?` now count roll
  and scan pictures and hardware segments as acquired, no longer count the frame STOP reads again as drawn, and count
  every frame the screen leaves out, so acquired equals drawn plus left out once nothing is in flight; reports of
  earlier releases are not comparable ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
