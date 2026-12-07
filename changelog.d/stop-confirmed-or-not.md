Added:

- `:SYSTem:STATe?` tells whether the hardware confirmed a STOP (`acq stop observed`) or not (`unconfirmed`), and
  whether the screen took the record of a completed SINGLE (`single takeover`); `:TRIGger:STATus?` answers STOP as
  before ([SCPI](docs/scpi.md)). An unconfirmed STOP is logged at once, not only after the retries.
