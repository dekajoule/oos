Changed:

- Analysers > Bandwidth measures the record in the background: a deep record no longer slows the screen down, the
  page shows the last result marked `updating` while a newer record's is computed, the last record is measured also
  after STOP or a Single, and a changed setting stops the computation out. `:BANDwidth:ITEM?` of a record of more
  than 65536 points is measured in the same background and answered within 3 s, `9.9E37` if it is not ready by then
  ([Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
