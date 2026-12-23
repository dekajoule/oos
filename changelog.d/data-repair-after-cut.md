Fixed:

- Storage: a power cut that left a file of OOS's storage without its name no longer leaves the storage out of use
  (settings and SSH keys gone until a repair by hand). The start repairs that state by itself, and only that: the file
  goes to `/oos/lost+found`, the start-up screen warns "Repaired after a power cut", and any other damage is left alone
  as before ([Troubleshooting](wiki/Troubleshooting.md),
  [ADR 0126](docs/adr/system/0126-the-data-area-repairs-the-leftovers-of-a-cut-by-itself.md)).
- Updates: when the scope waits to be switched off after an update (`update.warm_restart = off`, or a restart that
  failed), it closes OOS's storage first and says so, so the switch-off it asks for cannot damage it
  ([Updates and Going Back](wiki/Updates-and-Going-Back.md)).
