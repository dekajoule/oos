Changed:

- With `net.ipv6 = on` the scope keeps its IPv6 addresses across starts and updates on every image, not only on an
  image built for one unit: the MAC address is written to `/oos/system.conf` at the first start and given to the
  Ethernet driver when it loads. Names resolve on a network without IPv4, from the name servers in the router's
  advertisements (RDNSS). A copy of the card for another scope needs `/oos/net/ipv6.secret` and `eth.mac` deleted
  ([Installation](wiki/Installation.md#backing-up-and-cloning-the-card)).
