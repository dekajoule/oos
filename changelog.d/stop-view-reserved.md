Changed:

- In STOP, while the records kept for the screen are at their bound in memory, a new view of the stopped record is
  no longer read from the acquisition memory and thrown away every 20 ms: it is read once there is room, and the
  record shown stays until then ([process memory containment](docs/memory.md)).
