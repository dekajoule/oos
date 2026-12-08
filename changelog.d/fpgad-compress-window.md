Fixed:

- `oos-fpgad --compress k` with a read-out window (`--n`, `--at`) no longer stalls the read: a window whose first point
  lies on the 8 x k grid plays its own compressed points, any other is read as the whole record
  ([record-play.md](docs/protocols/record-play.md)).
