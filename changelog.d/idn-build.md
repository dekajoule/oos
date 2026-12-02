Interface:

- Announced: from the release after the next one, the fourth field of `*IDN?` also names the image's build
  (`oos-ui 0.2.5 build 20261201-100152`), so two builds of one release can be told apart; the answer keeps four fields
  (ADR 0099, [SCPI reference](docs/scpi.md)). A client that reads the version from that field should take its second
  word.
