# ADR 0100: the screen is served over VNC, with noVNC in the program

- Status: proposed
- Date: 2026-12-05
- Category: system

## Context

The web remote shows the screen as a PNG that the page asks for again and again (`/screen.png`, long poll). Each
picture is the whole screen, about 50 to 150 KB, so the page follows a changing trace at a few pictures a second and
its touch is taps and drags sent as text commands. People who work at the bench from a computer asked for the screen
as it moves, with a mouse and a keyboard, and for desktop VNC viewers, which many labs already use for other
instruments.

VNC (RFB 3.8, RFC 6143) sends only the rectangles that changed, has a pointer and keys in the protocol, and every
operating system has viewers. A browser speaks it through a WebSocket with noVNC, a JavaScript client under MPL-2.0.

## Decision

`oos-ui` has a VNC server of its own (`ui/src/vnc.rs`, on `libc` and the standard library only): the web remote's
page `/vnc` with noVNC 1.7.0 built into the program (`ui/web/novnc/`, one minified module, gzip, 57 KB, unchanged),
its WebSocket `/websockify`, and a port of its own, 5900, for desktop viewers behind the switch Remote services > VNC,
off by default. The viewers' pointer and keys become the text commands of `/cmd` (`down`, `move`, `up`, `wheel`,
`keysym`, `context`), so they act as the panel's touch, a USB mouse and a USB keyboard do.

## Alternatives

- A faster `/screen.png` alone: still whole pictures, and no desktop viewers.
- An external VNC server on the image (x11vnc, a framebuffer server): it would read the screen from the kernel and
  not know when the frame loop drew a new one, and it brings a C program and its libraries into the image.
- noVNC from a CDN instead of in the program: a scope on a bench network often has no internet, and the page would
  load code from elsewhere.

## Consequences

- One more network service, unauthenticated like the web remote, SCPI and VXI-11 (RFB security type None). Its port is
  off by default; the page goes with the web remote's switch. It changes the scope through touch and keys only, as
  `/cmd` does, so `net.allow` does not limit it (ADR 0025).
- noVNC is third-party code in the tree, named in `THIRD-PARTY-LICENSES.md`; `ui/web/novnc/README.md` says how the
  file is made again for a new version.
- The frame loop hands each screen to the viewers as it does to the live picture (`shots.rs`), without a copy when
  nobody watches. A viewer is a thread on the slow cores at nice 10, four at most.
- Encodings: TightPNG for noVNC, ZRLE for desktop viewers (deflate with a sync flush, `gfx::png::deflate_sync`), Raw
  for any other viewer.

## References

- `ui/src/vnc.rs`, `ui/src/site.rs` (`Site::take`, `Site::commands`), `ui/remote/src/http.rs`, `ui/src/shots.rs`
- docs/http.md (`GET /vnc`, `GET /novnc.js`, `GET /websockify`), docs/network.md 4
- RFC 6143 (RFB 3.8); noVNC, https://github.com/novnc/noVNC
