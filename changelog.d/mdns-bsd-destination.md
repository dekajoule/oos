Fixed:

- oos-ui builds on FreeBSD, DragonFly, OpenBSD and NetBSD computers: its mDNS responder reads where each packet went
  (the interface, and whether it was sent to the group or to the computer itself) from the two messages these
  systems send instead of the one of Linux and macOS
  ([network.md](docs/network.md#41-the-scope-by-name-mdns-and-dns-sd)).
