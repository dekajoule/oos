Changed:

- Display: the one batch per screen refresh is kept only for the views where it shows as many records a second as
  reading batches back to back; for the others, such as several channels at 1 us/div or one channel at 200 ns/div, the
  scope measures both ways for about a second after a change of settings and reads back to back again, at the rate
  it had before, unless reading back to back leaves more than one picture without its new records in the half
  second it measures.
