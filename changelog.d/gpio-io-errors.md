Fixed:

- GPIO failures reach the fallible gear and logic-probe callers. Existing infallible bus adapters log failures
  instead of silently ignoring them ([Troubleshooting](wiki/Troubleshooting.md)).
