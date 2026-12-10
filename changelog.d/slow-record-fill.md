Changed:

- Acquisition: at 1 ms/div with 100 k points a batch no longer waits for a third record that cannot come before it
  reads the two it has. About 58 records a second instead of 46 are expected on a DHO924S; not yet measured on a
  unit.
