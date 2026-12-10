Fixed:

- Frequency, period, duty and the other timing measurements of a running 1 M record at slow time bases are those of
  its raw records again: the background measurement measured the min/max pairs of the live compression shown between
  them, and `:MEASure:ITEM? FREQ` answered 1.02 to 1.07 MHz or no value for a 1 MHz square two times in three
  (unit). A Frequency row on a deep record (10 M and more) now asks for its raw window, as a Mean row did; without it
  the record's pairs give no frequency instead of a wrong one.
