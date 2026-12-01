Fixed:

- Stalled acquisition reads stop and poll STOPPED at most ten times before capture work resumes. STOP remains
  responsive while persistent failures back off. Optional LA and raw re-read failures retain analog frames
  ([acquisition recovery](docs/protocols/acquisition-start.md#recovery-after-a-failed-c2h-read)).
