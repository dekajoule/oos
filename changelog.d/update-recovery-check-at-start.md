Fixed:

- Updates: after the USB stick install from the stock system wrote another build, OOS no longer treats the card as
  holding the build it installed last: the next start marks the build in recovery as untracked and says so in the
  log, a rollback cut by a power loss after its write is completed, and `oos-update leave` clears what OOS remembers
  about its updates before another system takes over the card
  ([Updates and Going Back](wiki/Updates-and-Going-Back.md)).
