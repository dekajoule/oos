Fixed:

- Each `device-test.py --sim` run gets its own report directory and its own simulator ports by default, so runs at
  the same time no longer test one simulator or overwrite each other's results ([Host tools](tools/README.md)).
- A `device-test.py --sim` run checks right after the start that the simulator on its ports is the one it started
  (its `*IDN?` and the web port's identification). When another program holds a port, the run starts once more on
  other free ports, and fails when that does not help either; the report names the port and the foreign answer, and
  the foreign simulator gets nothing but `*IDN?`
  ([Device testing](docs/device-testing.md#the-report-and-a-run-without-a-scope)).
