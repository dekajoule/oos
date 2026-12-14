Fixed:

- MHO900: with the unit's own generator recording (`mho-modulation.py`, as `/oos/mho-modulation.txt`), each generator
  sets its amplitude and offset with that unit's scale; with one fixed scale a 1 Vpp sine came out 1.7 % low and 4 mV
  high on an MHO934 ([MHO900](docs/mho.md)).
