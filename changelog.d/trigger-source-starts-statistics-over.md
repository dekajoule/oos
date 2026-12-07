Fixed:

- Trigger: choosing another trigger source in the menu (Source, Source A and B, Data and Clock, Level of) starts the
  measurement statistics over, as `:TRIGger:...:SOURce` and `:TRIGger:SOURce2` did; before, the statistics went on
  over records of the old source and the new
  ([Measurements and analysers](wiki/Measurements-and-Analysers.md#statistics)).
