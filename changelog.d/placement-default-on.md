Changed:

- The threads of the scope's software run on fixed cores by default: the screen on one fast core, the acquisition on
  the other, and the card's transfer interrupts on the slow cores. `perf.place = off` in `/oos/system.conf` goes back
  to the old placement.
