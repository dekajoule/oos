Changed:

- Acquisition: at 1 ms/div with 100 k points a batch no longer waits for a third record that cannot come before it
  reads the two it has: about 58 records a second instead of 46 on a DHO924S (expected from the host model, not yet
  measured on a unit).
