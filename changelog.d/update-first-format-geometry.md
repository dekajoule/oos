Fixed:

- Data partition: the first format refuses a partition, or a board description, smaller than the 16 MiB layout before
  it reads or writes anything, and the message names the missing sectors first.
