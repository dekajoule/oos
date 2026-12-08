Fixed:

- `tools/sdcard-clone.sh read` and `fit` no longer stop on Linux with "Illegal number" when the free space next to the
  image or the size of the file system is above 2 GiB: mawk wrote those sizes as `1.48428e+11` (#4)
  ([SD card backup](docs/sdcard-backup.md)).
