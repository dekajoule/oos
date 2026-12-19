Fixed:

- MHO900: the Force trigger key now takes a capture without waiting for the trigger's edge, and at once: the board's
  AUTO sweep makes the frame, the wait for a trigger that was running is given up, then the sweep goes back to the one
  set. It did nothing but re-arm before; with the trigger on an input with no signal it took no capture
  ([MHO900](docs/mho.md)).
