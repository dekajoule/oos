Fixed:

- Updates: the kexec trial start of an update no longer checksums the whole new kernel and initramfs again after the
  jump, a slow step that a running hardware watchdog (`boot.watchdog = on`) could cut short with a reset at a large
  package; the package is still verified before the start and again by the started build (not yet verified on
  hardware here; [update.md](docs/update.md#purgatory-digest)).
