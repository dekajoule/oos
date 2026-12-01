Changed:

- Startup settings replace the last working setup only after 10 seconds without edits after startup succeeds,
  including starts without a startup screen. Slow saves run outside the frame loop. Switching off at the mains can
  lose changes since the last stable save; steady editing restarts the ten-second wait with each change. Use the
  power key to save current settings; it waits for storage to finish
  ([Saving settings](wiki/Updates-and-Going-Back.md)).
