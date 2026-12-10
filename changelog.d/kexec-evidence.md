Added:

- Updates: a kexec start of an update keeps a short note on /oos (the last three, 48 KiB at most): sizes, the kexec
  tool's output, a marker right before the jump, the watchdog handoff state, and a line from the new kernel once it
  reached rcS. After a reset or a hang, `oos-update status` (line `last kexec`) and System > Update tell whether the
  load failed, the start ended before the jump, or nothing was heard after it (not yet verified on hardware;
  [update.md](docs/update.md#kexec-evidence)).
