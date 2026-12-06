Interface:

- `:SYSTem:PIPeline:COUNt?` (experimental) also answers how many frames are still on their way to the picture and how
  many acquisitions were lost to a failed read, whose number of frames is unknown. Read while nothing moves, acquired
  equals drawn plus left out plus on their way, except for records the zone or protocol trigger refuses in software
  and a dropped protocol trigger candidate, which are not counted yet ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
