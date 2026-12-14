Added:

- Acquisition: `acq.flow = on` in `/oos/system.conf` (off by default) reads the batches of the views the scope locks to
  the screen back to back, as fumingcaps' fork does, and still shows each in a step of its own or with one other: 4
  channels at 10 us/div about 890 records a second instead of 765
  ([ADR 0121](docs/adr/hardware/0121-aimed-batches-can-be-read-back-to-back-each-armed-right-after-the-read-before.md))
  (unit).
