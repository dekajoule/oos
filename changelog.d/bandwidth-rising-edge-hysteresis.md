Fixed:

- The Bandwidth test finds the rising edge of its picture with hysteresis: noise on the falling edge stepping back
  up across the middle was taken for it now and then, and that fold gave no numbers (about one in 300 on a square at
  50000 bins; checked on a DHO924S).
