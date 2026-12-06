Added:

- `boot.watchdog = on` in `/oos/system.conf` (off by default) restarts the scope 10 s after a kernel panic and lets
  the hardware watchdog reset one that hangs, only when the start restored the boot selection and verified it; after
  three panic restarts within 10 minutes the next panic halts. The watchdog's kicker can hand the device over; an
  update's restart into the new build by kexec does not use that yet, so keep the key off on a scope that installs
  updates by kexec ([watchdog and panic restart](docs/boot.md#watchdog-and-panic-restart)).
