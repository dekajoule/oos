Fixed:

- Update: when an install by kexec start wrote and read back the new build but could not save the update state
  afterwards, the build is no longer written over with the previous one. The next OOS start counts it as installed
  ([Updates and Going Back](wiki/Updates-and-Going-Back.md)).
