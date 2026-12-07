Fixed:

- oos-ui ends within 2.5 s when it is stopped (an update's restart, a quit, the memory exit), also with a busy
  worker or a stalled card write: a worker that does not stop in time is named in the log and left to the process
  exit, and the panel is restored only once the GPU helper is gone ([boot](docs/boot.md#closing-oos-ui)).
