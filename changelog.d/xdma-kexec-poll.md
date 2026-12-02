Fixed:

- Acquisition: with `xdma.params = poll_mode=0` (MSI completion) a start after an installed update no longer times
  out on every record: a kernel started by kexec always loads xdma with polling and says so in the log
  ([FPGA boot](docs/protocols/fpga-boot.md)).
