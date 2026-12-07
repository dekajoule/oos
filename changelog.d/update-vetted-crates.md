Changed:

- The update checks a package's signature with the crate `ed25519-dalek` (strict verification) and its hashes with
  `sha2`, and unpacks the image's ramdisk with `miniz_oxide`, in place of code of our own; a signature with a key or
  an R of small order is now refused ([update.md](docs/update.md)).
