Changed:

- RUN or SINGLE right after STOP waits until the batch the scope was still drawing at the STOP is drawn, so a buffer
  still in use is never read into again; the status line says "RUN waits for the stopped run" while it does. After
  a normal STOP nothing changes.
