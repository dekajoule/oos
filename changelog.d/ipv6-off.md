Fixed:

- IPv6 off (`net.ipv6`, the default) now really switches IPv6 off: the scope takes no IPv6 address on Ethernet, WLAN
  or the USB cable. Before, off only kept the services on IPv4, and the scope still took IPv6 addresses from the
  router that were made from its MAC address and with it carried an identifier of the SD card
  ([Remote Control](wiki/Remote-Control.md#ethernet)).
