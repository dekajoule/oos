Added:

- System > System info shows the boot card's bus timing and clock (`HS 50 MHz`, `SDR104`), amber when the card runs
  slower than high speed, and `:SYSTem:CARD?` answers the same
  ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)). By default the timing comes from the kernel log, `HS (kernel log)`,
  and the clock reads 0: the clock is shown only when debugfs is mounted, which OOS does not do. Without a timing the
  line and the answer say why: the card off, removed, a log line the device tree contradicts (amber), the log still
  being read, or the card still being identified.
