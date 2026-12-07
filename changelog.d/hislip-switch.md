Added:

- **System > Network > Remote services > HiSLIP** switches HiSLIP (TCP 4880, VISA `TCPIP::<scope>::hislip0::INSTR`)
  on the scope on or off, independently of SCPI and VXI-11 (`remote.hislip`). It is off by default, so a scope
  listens on 4880 only after its owner switches it on; then it is announced as `_hislip._tcp` and named in the LXI
  identification, and `net.allow` limits it like the other services. Switched off, the port closes with its
  sessions. A computer serves HiSLIP as before. Tested on a computer only, not yet on a scope
  ([Remote Control](wiki/Remote-Control.md)).
