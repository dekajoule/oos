Changed:

- Acquisition: the views the scope locks to the screen read their batches back to back, as fumingcaps' fork does, and
  still show each in a step of its own or with one other: 4 channels at 10 us/div about 890 records a second instead of
  760. On by default; `acq.flow = off` in `/oos/system.conf` is the way back
  ([ADR 0121](docs/adr/hardware/0121-aimed-batches-can-be-read-back-to-back-each-armed-right-after-the-read-before.md),
  [ADR 0122](docs/adr/hardware/0122-aimed-batches-are-read-back-to-back-by-default.md)) (unit).
