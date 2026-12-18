Fixed:

- The Bandwidth test and `:BANDwidth:ITEM?` in RUN with the live compression fold the last raw record, not the
  min/max pairs shown between raw records, which gave no step response or a wrong one (checked on a DHO924S).
