Changed:

- RUN or SINGLE right after STOP starts only once the batch still being drawn at the STOP is drawn, so a buffer still
  in use is never read into again; it is checked every 250 µs. While it waits, oos-ui logs "RUN waits for the stopped
  run" on stderr once per STOP. After a normal STOP nothing changes.
