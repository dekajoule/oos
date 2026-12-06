Added:

- The web remote has a second page, VNC (`/vnc`), while Remote services > VNC is on: the screen through noVNC, which
  sends only what changed on it instead of a whole picture each time, and takes the mouse as a finger, held and dragged
  as on the scope. The wheel, the right button and the keys act as those of a mouse and a keyboard on the scope; the
  page shows the pointer as a dot ([HTTP reference](docs/http.md)).
- Remote services has a new switch, VNC, off by default: the VNC page and port 5900 for a desktop VNC viewer (TigerVNC,
  RealVNC, the viewer of macOS), with the same screen, touch, keys and wheel as the VNC page. Updates follow the screen
  at the rate the scope draws it; desktop viewers get ZRLE, a few KB an update. Four viewers at most, a fifth is told so
  ([Network](docs/network.md)).
