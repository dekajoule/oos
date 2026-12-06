Changed:

- Acquisition: the wait for the first record of a batch polls every 50 us around the earliest time the record can be
  complete, instead of only every 500 us, so a batch can be read up to about 0.5 ms sooner
  ([acquisition start](docs/protocols/acquisition-start.md)).
