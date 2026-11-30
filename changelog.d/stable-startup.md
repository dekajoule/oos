Fixed:

- Startup settings replace the last working setup only after a minute of stable operation. Slow setup saves run
  outside the frame loop ([Architecture](docs/architecture.md)). Switching off at the mains loses changes of the
  last minute, rather than the previous two-second interval. Use the power key to save current settings; it waits
  for storage to finish.
