Fixed:

- The phase measurements (RRPHase, FFPHase, RFPHase, FRPHase) read from -180 to 180 degrees, as on the stock
  firmware; the same phase read -66 or +294 degrees depending on where the edges fell in the record
  ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
