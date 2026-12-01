Changed:

- Startup settings replace the last working setup only after 60 seconds without edits after startup succeeds,
  including starts without a startup screen. Slow saves run outside the frame loop. Switching off at the mains can
  lose all changes since the last stable save, rather than only the previous two seconds. Use the power key to save
  current settings; it waits for storage to finish ([Saving settings](wiki/Updates-and-Going-Back.md)).
