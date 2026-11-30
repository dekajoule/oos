Fixed:

- SCPI `:MEASure:CLEar ITEM<n>` removes only the numbered measurement. Empty arguments and `ALL` still clear all
  measurements. Invalid indices preserve the selection ([SCPI](wiki/SCPI-and-VXI-11.md)).
