Fixed:

- Updates: the kexec trial start of an update, and the start of the boot card's SDR104 trial, no longer checksum the
  whole new kernel and initramfs again after the jump, a slow step that a running hardware watchdog
  (`boot.watchdog = on`) could cut short with a reset at a large package. An update's package is still verified before
  the start and again by the started build; the SDR104 trial checks the image in `recovery` before it loads it (not
  yet verified on hardware here; [update.md](docs/update.md#purgatory-digest)).
