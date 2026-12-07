Changed:

- SCPI, VXI-11 and HiSLIP: their answers share the reply memory of the web remote. While other clients have long
  answers they have not read yet, a long answer waits until they have read (a short one such as `*IDN?` still comes at
  once); a message whose next answer finds no room for 2 s beside its earlier ones, and an answer larger than a client
  may hold, give error -363. Each takes at most 8 connections and 6 from one computer (VXI-11: 16 links, 12 for one
  computer; HiSLIP: 4 sessions, 3 from one computer); HiSLIP tells a refused connection so with its fatal error 4
  ([SCPI and VXI-11](wiki/SCPI-and-VXI-11.md)).
