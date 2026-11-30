Fixed:

- Updates stop the FPGA link before kexec, then restart warm after installation before starting acquisition. The
  warm start begins the ordinary update trial ([Updates and Going Back](wiki/Updates-and-Going-Back.md)).
- A failed kexec install ends before the experimental ADC clock check, so it leaves no clock-trial marker. A failed
  restart after stopping the FPGA link is retried once with `reboot -f`.
