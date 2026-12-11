# Remote control

> **Apart from SSH, OOS has no authentication.** Everything else here is open to anyone who can reach the scope.
> Keep it on a trusted bench network and never connect it directly to the internet.

| Interface | Port | Purpose |
|---|---|---|
| Web remote | 8080 | live screen, keys, knobs, touch in the browser; saves screenshots and CSV to your computer |
| SCPI over TCP | 5555 | [[SCPI and VXI-11]]: the DHO800/DHO900 subset and OOS extensions; RAW reads retained native CH memory, and references retain their own native timing |
| VXI-11 | 111, 9009 | on the scope, where port 111 is free: VISA `TCPIP::<ip>::INSTR` |
| HiSLIP | 4880 | the same SCPI interpreter, `TCPIP::<ip>::hislip0::INSTR`; on the scope off by default (**System > Network > Remote services > HiSLIP**, not yet tried on a scope), on a computer always on |
| LXI identification | 8080 | `/lxi/identification` |
| MCP | 8080 | `POST /mcp`: tools `scpi` and `screenshot` for AI assistants |
| Problem report | 8080 | `GET /report.tar`: the [problem report](https://github.com/dekajoule/oos/blob/main/docs/report.md) with serial numbers, addresses, names and keys taken out, only from the Allowed networks; `:SYSTem:REPort?` gives its JSON |
| SSH | 22 | root shell with the scope's own password or a trusted key, off by default ([below](#ssh)) |
| mDNS, DNS-SD | 5353 (UDP) | the scope by name, `http://dho924s-123456.local:8080`, and its services for browsing ([below](#ethernet)): the web remote (`_http._tcp`, path `/`), LXI discovery (`_lxi._tcp`, path `/lxi/identification`), the SCPI socket and VXI-11, and HiSLIP while its switch is on; on a computer (`--serve`) HiSLIP instead of VXI-11 |

**A program for the desktop:** [oos-desktop](https://github.com/dekajoule/oos-desktop) shows and controls the scope
from Windows, macOS or Linux: the live waveforms, Run/Stop, the settings, cursors, measurements, screenshots and
records as files. It reaches the scope over the network, or over the USB cable (so far tried from a Mac only). It talks SCPI like any other program, so nothing on the scope needs
more than the switches below. How to install and use it: [the oos-desktop
wiki](https://github.com/dekajoule/oos-desktop/wiki).

None of them slows the scope down: they are read without waiting, and the live picture of the web remote is made on
the slow cores with spare time only. All of them run over Ethernet, over [WLAN](#wlan) and over a
[USB cable](#usb-cable).

## Web remote

Open `http://<scope>:8080/`. Click on the picture to touch the screen, drag to swipe. It scales with the window, so it
also works on a phone. The buttons at the bottom save a screenshot or the last record to your computer, as CSV or
binary; CSV takes records up to 2 million points, larger ones go as binary, through Storage on the scope or over SCPI.
The Update link leads to the update page ([[Updates and Going Back]]).
Every address of the web remote, for a script or a program of your own:
[docs/http.md](https://github.com/dekajoule/oos/blob/main/docs/http.md).

The live picture is a PNG (about 90 to 115 KB, depending on what the screen shows). **Live picture format** can switch
it to the uncompressed 1.8 MB BMP, or to a JPEG (below). The choice is kept in the browser. The PNG is made off the
scope's frame loop, only of a changed screen, up to 20 a second (about 13 reach a browser over Ethernet); the page gets
each new picture as soon as it is made, and while the screen stands still it gets "not modified" instead. The scope's
own screen does not slow down for it. Pause stops the pictures, and a tab in the background stops them too.

**From 0.1.6** the web remote, SCPI and VXI-11 no longer slow the scope down: on a DHO924S its screen stays at 30 frames a second with two browsers open (0.1.5: 16 with one), and the browser gets about 13 new pictures a second over Ethernet instead of 4 to 5. A script that keeps an SCPI connection open costs no frames either.

**From 0.1.7** **System > Network > Remote services** switches the web remote, SCPI and VXI-11 on or off, each on its
own. **From 0.2.4** HiSLIP has a switch there too, off by default: switch it on for VISA programs that want a
`hislip0` resource. On a computer the page shows HiSLIP with its actual port while it listens, or off while the port
is unavailable; VXI-11 is off, and those two switches change nothing. **From 0.1.8** the live picture can be a JPEG made by the scope's video encoder (the button JPEG next
to PNG): about 75 KB a picture against 115 KB, at under a third of the processor time of a PNG; text is a little less
sharp, and screenshots stay PNG.

**Who may connect:** **System > Network > Remote services > Allowed** names the computers that may reach the scope, as
address prefixes (`192.168.1.0/24 fd00::/8`); the scope's firewall drops everything else, on every port. Left empty,
it means **this network only**: computers on the networks the scope is on (Ethernet and WLAN, IPv4 and IPv6),
link-local addresses (a cable straight to a computer) and the [USB cable](#usb-cable); the **Firewall** row then says
`on: this network`. Up to 0.2.3 an empty Allowed let every address in, and with IPv6 on that reached the scope from
wherever its prefix is routed. To let in every address that can reach the scope, enter `0.0.0.0/0 ::/0`. Details:
[docs/network.md](https://github.com/dekajoule/oos/blob/main/docs/network.md) 6.

In the Allowed picker, the fill shows the saved list and the border follows focus. An empty list leaves no row filled.

**From 0.1.15** the BMP picture, the MCP screenshot and the update page use background senders. When both senders are
busy, the next answer that needs one gets `busy, try again` (HTTP 503). The web page retries on its own.

On a scope, the MCP tool `screenshot` takes its PNG from the next panel frame submitted after the request is
accepted. It works with GPU and CPU drawing. Earlier submissions and separate HDMI pictures cannot answer it.
The scope accepts up to two screenshot requests at once. If both capture slots are occupied, the tool returns
`panel capture busy`. If the renderer changes, the capture is lost, or the sender waits five seconds without pixels,
the tool returns `panel capture unavailable`. Both are JSON-RPC errors (`-32000`) carried in HTTP 200. A script can
make a fresh call after either error or after HTTP 503. This scope behaviour is not yet verified on hardware.

**From 0.2.4** the web remote answers every request it does not take: a request head over 16 KiB gets 431, more than
eight requests at once (six from one client address) get 503, and an answer the scope has no memory for just now gets
503 too; one larger than 64 MiB (a `/wave.bin` of a very long record) gets 409: use Storage on the scope for it.

## Ethernet

Tap the network box at the top right: it shows the addresses of Ethernet and WLAN and the address of the web remote. The box itself shows only its name and a green dot (or a dash without a link) by default, so a picture of the screen does not pass the address on; **System > Network > Show address** shows the address in the box.

**From 0.1.12 the scope has a name:** `http://dho924s-123456.local:8080` (model and serial number) reaches it on any computer that speaks mDNS (macOS, Linux with Avahi, Windows 10 and later), also when it only has a link-local address on a cable straight to the computer. Computers that browse find the web remote, SCPI and VXI-11 (DNS-SD), and HiSLIP while it is on. **System > Network > Remote services** switches mDNS off and changes the Name, which is also the host name the scope sends to DHCP, so a router lists it. When another device has the name already, the scope takes `<name>-2`.

The Name picker marks the chosen name, including the default when no custom name is set, even if the picker
label is shortened. With mDNS on, the Name row adds `.local` and shows the announced name after a conflict
(for example, `<name>-2.local`). The choice in the picker stays the same.

The scope takes an address by DHCP. Without a DHCP answer it takes a link-local address, 169.254.x.y (from 0.1.9; before, 192.168.177.64), and without a cable none at all. **System > Network** shows the speed of the link. From 0.1.6, a link that comes up at 10 Mbit/s gets one more negotiation by itself (**10 Mbit retry**, on by default). If your scope still ends at 10 Mbit/s after a cold start, please report it with `/tmp/oos-ui.log`.

**IPv6** is off unless `/oos/system.conf` says `net.ipv6 = on` (read at the start: a change counts from the next one).
Off, the scope has no IPv6 address on Ethernet, WLAN or the USB cable and speaks IPv4 only. Up to 0.2.3 off only kept
the web remote, SCPI, VXI-11 and SSH on IPv4: the scope still took IPv6 addresses from the router, made from its MAC
address, which comes from the SD card, so the card could be told apart by them. With `on` its IPv6 addresses do not
carry the MAC, and the services listen on IPv6 too. Details:
[docs/network.md](https://github.com/dekajoule/oos/blob/main/docs/network.md#8-ipv6) 8.

## WLAN

Put a TP-Link Archer TX10UB Nano (RTL8851BU, 2.4 and 5 GHz), a TP-Link Archer T2U Nano (RTL8811AU, 2.4 and 5 GHz)
or an RTL8188EU stick into the front USB port, then **System > Network > Find WLAN networks**, tap a network and enter
the password on the on-screen keyboard ([[First Steps]] has how to correct inside it). It joins by itself from then on:
open, WPA, WPA2 and WPA3 personal networks. Everything open on Ethernet is then open on that network too. Details:
[docs/wlan.md](https://github.com/dekajoule/oos/blob/main/docs/wlan.md). On the DHO924S of the author the scope has
joined a home network with a password and worked over it for days.

Back on the WLAN password or hidden-name keyboard returns to the list with its results.

An RTL8188EU stick may join a network and still pass almost no data: on a DHO804 it did so with a TP-Link Deco
mesh, while it worked through a phone's hotspot. If that happens, use one of the TP-Link sticks or Ethernet.

The scan list includes every network in the radio's table, keeps recent results and refreshes while open.
Existing rows keep their positions while the list is open; new names go at the end.

Saved networks survive a power cut during saving and a failed WLAN start. A failed save is shown on screen.

## USB cable

No Ethernet at the bench? A USB cable from your computer to the USB-B port on the back of the scope does the same job.
Switch on **System > Network > Remote services > USB network** (off by default: **tried on one scope with a Mac and Windows 11 so far**,
please tell us in [#235](https://github.com/dekajoule/oos/issues/235) how it went). The computer then sees a new
network adapter and gets an address by itself:

- **Windows** 10 and 11: a "Remote NDIS" network adapter, with Windows' own driver (nothing to install). If it shows as
  an unknown device, remove it once in the Device Manager and plug the cable in again.
- **macOS**: a new USB Ethernet interface in System Settings > Network (CDC ECM, no driver needed).
- **Linux**: a `usb0` or `enx...` interface (cdc_ether or rndis_host).

The scope is at **192.168.235.1**: `http://192.168.235.1:8080`, VISA `TCPIP::192.168.235.1::INSTR`, SCPI on port 5555,
and its `.local` name works too. **USB address** on the same page shows it. The scope gives your computer no gateway
and no DNS server, so your computer's internet connection stays as it is, and the scope gets no internet through it.
The computer on the cable is always let in, whatever Allowed says. For a shell, use [SSH](#ssh) over the cable:
`ssh root@192.168.235.1`. If 192.168.235.x is already used on your network, another range can be set in the system
settings file ([docs/usb-device.md](https://github.com/dekajoule/oos/blob/main/docs/usb-device.md)).

## SSH

SSH is the only shell on the network. **From 0.1.14** there is no telnet any more: nothing listens on port 23, and
the telnet switch is gone from Remote services (an old setting of it is ignored). The serial console keeps its shell.

SSH is off until you switch it on, and it listens only to the addresses you allow. The first login:

1. **System > Network > Remote services > Allowed**: pick the network the scope is on, or Other for your computer's
   prefix (`192.168.1.0/24`).
2. **SSH** on.
3. **SSH settings > Show password** shows `ssh root@<address>`, the password and the host key's fingerprint. Run that
   command on your computer, check that it shows the same fingerprint, answer `yes` and type the password.
4. For a login without the password: `ssh-copy-id root@<address>`, or import a key from a USB stick on the SSH settings
   page. Then Password login can go off.

The password, the host key and the keys stay over updates and power cycles. `scp` and `sftp` copy files. Details:
[docs/ssh.md](https://github.com/dekajoule/oos/blob/main/docs/ssh.md) and
[docs/network.md](https://github.com/dekajoule/oos/blob/main/docs/network.md) 7.

## SCPI

[[SCPI and VXI-11]] describes the ways in, the syntax and every command family, with Python examples. From 0.1.9 also the counter: `:COUNter:ENABle|SOURce|MODE|NDIGits`, `:COUNter:CURRent?`, `:COUNter:TOTalize:CLEar`.
