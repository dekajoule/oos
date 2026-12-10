Added:

- `boot.card_bus = sdr104` in `/oos/system.conf` (off by default, not yet verified on hardware) tries the boot card in
  SDR104 for one start: the scope restarts the installed build by kexec with SDR104 offered, and the installed image
  stays at high speed. A trial that hangs is followed by the stock Android first (assumed, not yet verified); start
  OOS again from there. After 2 failed trials of a build its starts stay at high speed until the setting changes.
  System > System info shows `Card bus asked` next to what the card negotiated
  ([the SDR104 trial](docs/boot.md#the-sdr104-trial-receipt)).
