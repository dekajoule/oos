Fixed:

- In Average (in software) a new time base, horizontal position, zoom, vertical scale, offset or channel starts the
  average over, and it starts as a plain mean of the records until the count is reached, as on the stock firmware. The
  trace of the old view faded out over the new one for seconds, longer with a high count or at a slow time base. A new
  trigger level keeps the average ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
