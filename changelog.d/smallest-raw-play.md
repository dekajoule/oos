Fixed:

- CH1 + CH2 and CH1 + CH3 at 1 ns/div no longer stall the acquisition: the smallest read-out asks the FPGA for 128
  samples in all and reads every one of them ([record -> play](docs/protocols/record-play.md)).
