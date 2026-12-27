Added:

- Storage: with `data.userdata = on` in `/oos/system.conf` the free space of Android's data partition (about 25 GiB on a
  32 GB card) is there for your own files at `/data`, over SSH. Nothing is erased and the stock system keeps its files.
  Off by default ([boot.md](docs/boot.md#androids-data-partition),
  [ADR 0127](docs/adr/system/0127-the-free-space-of-androids-data-partition-is-used-in-place.md)).
