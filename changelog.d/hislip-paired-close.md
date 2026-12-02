Fixed:

- On a computer, HiSLIP releases both connection slots when the synchronous connection finishes closing. Accepted
  replies still drain in order after the client closes its write side, and closing the asynchronous connection first
  leaves the synchronous connection usable.
