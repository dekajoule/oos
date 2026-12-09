Changed:

- Display: at short time bases (5 ns to 200 ns/div), in High res and in Peak below the full rate the drawing threads
  fold only the rows a trace drew instead of every row of each channel's picture, for less work per batch at several
  channels; the picture stays the same.
