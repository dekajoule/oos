Changed:

- The threads of the scope's software run on fixed cores by default: the screen on one fast core, the acquisition on
  the other, and the card's transfer interrupts on the slow cores (verified on a DHO924S: steps take less time, the
  waveform rate is unchanged). `perf.place = off` in `/oos/system.conf` goes back to the old placement, where the
  screen and the acquisition share both fast cores and the GPU helper may use every core.
