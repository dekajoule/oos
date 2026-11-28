Fixed:

- Power off, Restart and a new update are no longer refused now and then with the note that an update is running
  when none is: the lock of the update state was only closed, not unlocked, and stayed held for a moment when the
  scope started another program just then
  ([Updates and going back](wiki/Updates-and-Going-Back.md)).
