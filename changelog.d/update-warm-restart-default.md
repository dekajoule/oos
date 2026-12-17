Changed:

- Updates: after an update has installed itself, the scope restarts by itself into the new build, which then confirms
  itself; no more switching off and on. `update.warm_restart = off` in `/oos/system.conf` brings back the screen that
  asks for it. Seen on DHO924S units; not yet tried on a DHO800
  ([Updates and Going Back](wiki/Updates-and-Going-Back.md),
  [ADR 0123](docs/adr/system/0123-an-update-restarts-by-itself-after-its-kexec-install.md)) (unit).
