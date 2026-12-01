Fixed:

- Updates stop the FPGA link before kexec, then wait for a power cycle after installation before starting acquisition.
  With `update.warm_restart = on`, they restart warm automatically (off by default until verified on hardware). The
  next start begins the ordinary update trial ([Updates and Going Back](wiki/Updates-and-Going-Back.md)).
- Every kexec install ends before the experimental ADC clock check, so it leaves no clock-trial marker. A failed
  restart after stopping the FPGA link is retried once with `reboot -f`.
