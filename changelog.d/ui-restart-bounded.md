Changed:

- After three crashes of the scope screen since its last run of ten minutes, it is restarted after 10 s and then
  30 s instead of every 2 s, and `/tmp/oos-ui.log` says why. During an update's trial start, restarts stay as before
  ([process memory containment](docs/memory.md#exit-ledger)).
