Fixed:

- MHO900: an I2C address trigger (ID/Addr) with the trigger on the board's first edge of the frame did not find the
  address when it ended more than a tenth of a screen after it (a slow bus at a fast time base): nothing was shown.
  A bus trigger now searches the rest of the record for the field ([MHO900](docs/mho.md)).
