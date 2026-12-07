Fixed:

- The automatic ADC core trim (`cal.core_offset = tight`) no longer runs after a completed SINGLE while its record is
  shown; it waits for the next RUN or SINGLE, as in STOP.
