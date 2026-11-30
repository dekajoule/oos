Fixed:

- An update no longer prints a WARNING about the boot logo's memory in its log; the logo's area (200 to 430 KiB,
  depending on the unit) is given back to the system at every start, since the panel never shows the kernel's logo
  ([Updates and Going Back](wiki/Updates-and-Going-Back.md)).
