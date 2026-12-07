Changed:

- Analysers > Bandwidth measures the record in the background: a deep record no longer slows the screen down, the
  page shows the last result marked `updating` while the next one is computed, and a changed setting stops the
  computation out. `:BANDwidth:ITEM?` answers a record of more than 65536 points from the page's result of the same
  record, else `9.9E37` ([Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
