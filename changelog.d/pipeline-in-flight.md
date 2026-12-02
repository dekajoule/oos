Interface:

- `:SYSTem:PIPeline:COUNt?` (experimental) also answers how many frames are still on their way to the picture and how
  many acquisitions were lost to a failed read, whose number of frames is unknown; acquired equals drawn plus left out
  plus on their way whenever the answer is read while nothing moves ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
