Fixed:

- In STOP, a view read again from the stopped record is shown only for the time base, delay and settings it was read
  for. After a quick change of view, a settings change or a Clear, the record read for the view before no longer
  replaces the view shown; until the view shown is read, the stopped record stays drawn at the new time base
  ([STOP on the hardware](docs/fork/stop-exact.md)).
