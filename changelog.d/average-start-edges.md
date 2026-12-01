Fixed:

- In Average (in software) with fast drawing, the average reaches its count after as many records as the count, also
  at Average 512 or 1024; it took many more. Average, another mode and Average again while stopped starts the average
  over at the next RUN, instead of blending into the old one ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
