Fixed:

- A `device-test.py --sim` run checks right after the start that the simulator on its ports is the one it started
  (its `*IDN?` and the web port's identification). When another program holds a port, or takes the connection and
  never answers, the run starts once more on other free ports, and fails when that does not help either; the report
  names the port and the foreign answer, and the foreign simulator gets nothing but `*IDN?`. A run stopped by Ctrl-C
  now ends with 130 (SIGTERM: 143) instead of 0, and stops the simulator it was starting
  ([Device testing](docs/device-testing.md#the-report-and-a-run-without-a-scope)).
