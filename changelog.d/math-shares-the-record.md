Changed:

- A math channel over a deep record that reads every channel of the record no longer copies them on each step, which
  keeps the screen quicker at memory depths of 1M and more. One that reads only some of the channels still copies
  those, so a record replaced while it is computed is not kept in memory.
