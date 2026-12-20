Fixed:

- MHO900: CH2, CH3 or CH4 alone with `/oos/mho-singles.txt` takes its scale's gain and offset in all four slots of the
  read path; two of them kept those of 1 V/div, which made the trace noisy at every other scale
  ([MHO900](docs/mho.md)).
