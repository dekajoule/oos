Added:

- The data area `/oos` gets a journal when OOS formats it the first time, so a power-off while a setting is saved no
  longer leaves it unmounted until it is repaired by hand. An area made by an earlier build keeps ext2 until you set
  `data.journal = on` in `/oos/system.conf` (off by default, not yet verified on hardware); the next start then adds
  the journal, keeps every file, and goes on if it is cut ([boot.md](docs/boot.md), "Journal").
