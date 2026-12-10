Interface:

- The fourth field of `*IDN?` now names the image's build after the version
  (`OOS,<model>,<serial>,oos-ui 0.2.5 build 20261201-100152`); the answer keeps four fields. A client that reads
  the version from that field should take its second word. Without a build file (a computer) the field stays
  `oos-ui <version>`. The maintainer waived the notice period of ADR 0099 (see [SCPI reference](docs/scpi.md)).
