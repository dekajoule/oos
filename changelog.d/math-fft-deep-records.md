Fixed:

- The Math FFT no longer blinks or vanishes at a memory depth of 1M and more: it asks for the raw samples of deep
  records, as the Spectrum does, and keeps its last spectrum while records of min/max pairs come in between and while
  a new one is computed. It then follows the signal at the rate of the raw reads.
