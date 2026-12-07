Changed:

- A batch of records read while the drawing workers still hold every read-out buffer now reaches the screen through
  its queue instead of losing all but its newest record (counted under `<no buffer>` of `:SYSTem:PIPeline:COUNt?`
  before). Only short batches at slow time bases could still meet this
  ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
