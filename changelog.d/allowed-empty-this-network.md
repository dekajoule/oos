Changed:

- An empty **Allowed** (System > Network > Remote services) now means this network only: the firewall lets in
  link-local addresses, the networks the scope is on (IPv4 and IPv6) and the USB cable, no longer every address.
  Before, with IPv6 on, the web remote, its update page, SCPI and VXI-11 answered from wherever the scope's IPv6
  prefix is routed. To let every address in, enter `0.0.0.0/0 ::/0`; the Firewall row says `on: this network`
  ([Remote Control](wiki/Remote-Control.md)).
