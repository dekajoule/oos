# Problem report

A problem report is one file a person attaches to an issue
([ADR 0120](adr/system/0120-a-problem-report-is-a-redacted-bundle-the-scope-never-sends.md)). The scope makes it and
keeps it; it never sends it anywhere. Host-tested; not yet verified on hardware.

## Making one

- **Menu > System > Report a problem** ([wiki](../wiki/Reporting-a-Problem.md)): the menu closes, the main loop makes
  the report of the next picture and opens the page Report a problem (`ui/src/ui/report.rs`) with what it holds (the
  preview, also under Show contents). **Save on USB stick** writes it into `/mnt/usb/OOS` (the folder of screenshots
  and setups), **Keep on the scope** into `/oos/reports`, as `oos-report-<YYYYMMDD-HH00>.tar` of the report's hour
  (`-2` and on after the highest number there), with a temporary file, fsync and rename (`store::write_durable`). The
  card keeps the last 5 reports and 8 MiB at most; the oldest go first, never the one just saved. The report stays in
  memory only while its page is open.
- The control FIFO and host scripts (`ui/src/cmd.rs`): `report <path>` makes the report of the next picture and
  writes it to `path`, which has to be below `/oos/reports` or `/mnt/usb` with no `.` or `..` on the way (ADR 0009;
  another path is refused with a line in the log); the log gets a line
  `oos-ui: report <path>: <bytes> bytes, sha256 <hex>`. The write takes the checks of every save (no link, no device,
  `store::write_durable`). While Power off or Restart closes the card, the report is refused like a screenshot.

## The file

GitHub takes no `.tar` as an attachment: a person packs it first (zip, or `gzip` to a `.tar.gz`); the preview, the
wiki and the issue template say so. An uncompressed tar (ustar), `<stem>.tar`, with one folder `<stem>/` (redacted
like a line, then letters, digits, `-`, `_` and `.`, never starting with a dot; `oos-report` when nothing is left):

| File | What |
|---|---|
| `report.json` | the report for a program (below) |
| `report.txt` | the same for a person, with the address to file it at the end |
| `screen.png` | the screen of the frame the report was made in; left out above 1 MiB, when the file would pass 2 MiB, or while the screen shows what identifies the unit (below) |
| `SHA256SUMS` | the SHA-256 of the three files above, as `sha256sum -c` reads it |

The whole file is at most 2 MiB; a section keeps at most its last 32 KiB of lines, with a first line that says how
many were left out. Every file has the hour of the report as its time.

`report.json`:

```json
{"schema":"oos-report","version":1,"created":"2026-12-11T14:00Z","oos":"0.2.3",
 "sections":[{"key":"software","title":"Software","lines":["oos-ui 0.2.3","build 20261201-100152"]}],
 "files":[{"name":"screen.png","bytes":61234,"sha256":"<64 hex digits>"}],
 "send_to":"https://github.com/dekajoule/oos/issues/new/choose"}
```

`created` is UTC to the hour. A field that changes its meaning raises `version`; a new section or field does not.

## Sections

| Key | What |
|---|---|
| `software` | the version of oos-ui, the build (`/etc/oos-build`), the release of the image in `recovery` as `oos-update status` names it, the kernel's release |
| `unit` | the board family, the model with its series, bandwidth and channels (not the serial number), how it was identified, the FPGA image's id |
| `system` | uptime, memory, the resident memory of oos-ui, the load, the CPU clocks, the free room of `/oos` |
| `state` | the source and the run state, channels, sample rate and record, the rates, the acquisition and display settings, the line of `:SYSTem:STATe?` |
| `pipeline` | the answers of `:SYSTem:PIPeline:COUNt?`, `:STAGes?` and `:PICTures?` |
| `settings` | `/oos/system.conf`, private keys without their values |
| `setup` | the current setup, private keys without their values |
| `log` | the last 200 lines of `/tmp/oos-ui.log` |
| `cadence` | the last 60 lines of `acq.cadence_log` in the last 256 KiB of the log, only when there are any |
| `crash` | the newest [crash archive](boot.md#crash-archive): its `info`, the end of its dmesg records (16 KiB) and of its console (4 KiB) |
| `notes` | what the report left out, and why (the screenshot) |

## Redaction

Every line passes one function (`Redact` in `ui/system/src/report/redact.rs`) on its way into the report; it removes
more than it must rather than less:

1. The private words of this unit, wherever they stand and in any case (also of letters that are not ASCII): its
   serial number, its MAC addresses (also with dashes and without separators), its name on the network and its host
   name, its addresses, the names of the WLAN networks it knows or sees, the SSH password, the time server and the
   time zone (set or from DHCP). Each becomes `<removed>`. A word of 2 or 3 characters goes only where it stands as a
   word of its own; a single character is not taken.
2. Addresses, also glued to a word (`lease198.51.100.7`, `ip_...`): IPv4 in a private range (`10.`, `172.16.` to
   `172.31.`, `192.168.`, `169.254.`, `127.`, `0.`) keeps its first two numbers (`192.168.x.x`), any other becomes
   `x.x.x.x`, a port stays; IPv6 becomes `x:x::x` (not when a letter follows: `board::dho` is a path of Rust); MAC
   addresses, six groups of one or two hex digits between `:` or `-` or three of four between dots, become
   `xx:xx:xx:xx:xx:xx`.
   IPv4 with dashes (`ip-198-51-100-7`) is masked too; a number with a leading zero is no part of an address
   (`00.01.03.00` is a version), so a zero-padded address (`198.051.100.007`, which the tools on the scope do not
   print) stays. The user and password of a URL (`smb://name@host`, up to the last `@` before the path) become
   `<removed>`.
3. Names on a network: labels of letters (also not ASCII), digits and `-` between dots whose last label has two
   letters or more (`time.home.lan`, `scope.local`) become `<removed>`, except file and device names (an ending such
   as `.log`, `.json`, `.conf`, `.tar`, `.new`, or a first label of 6 or more hex digits as in `fe330000.mmc`), a
   setting quoted in the log (a key of the setup or of `system.conf` such as `net.allow` or `ch1.vdiv`, or of a group
   such as `pacing.`), and the public names `github.com`, `githubusercontent.com`, `github.io`, `pool.ntp.org`.
   Versions (`0.3.0`, `v0.3.0-rc.1`) and builds (`20261210-170016`) end in a number and stay. Time zone names
   (`Europe/Berlin`) become `<removed>`.
4. Words: a run of 24 or more base64 characters (with `+`, `/`, `-`, `_`) holding capitals, small letters and a digit (a
   key); a word of capitals and digits shaped like a serial number (8 or more, at least 2 capitals and 4 digits);
   12 hex digits (a MAC address without separators); 16 or more letters and digits with both (a hash, a token, a
   password). Each becomes `<removed>`.
5. In `system.conf` and the setup, a key that starts with `net.`, `ssh.`, `wlan.`, `wifi.`, `eth.` or `tz`, or whose
   name holds `pass`, `psk`, `secret`, `token`, `key`, `ssid`, `serial`, `licen`, `mail`, `host`, `mac` or `server`,
   keeps its name and loses its value; the name of another key stays as it is, its value is redacted.

The screenshot is taken with the top bar showing no address, whatever System > Network > Show address says. It is left
out, with a note, while a page that shows what identifies the unit (Network, Remote services, SSH, Bluetooth, Date
and time: `IDENTITY_PAGES` in `ui/src/ui/report.rs`), a dialog (System info, About, the SSH password, a list) or the
WLAN keyboard is open. The one of `GET /report.tar` is the frame already drawn, maybe of a state before the screen's
now: it is left out when that frame or the screen now shows such a page, or Show address is on now or was when the
frame was drawn ([http.md](http.md#get-reporttar)). What another page shows is in the picture as it is on the screen;
`report.txt` claims the absence of private data for its text parts only.

Never in the text of a report: serial numbers, MAC and IP addresses, names on the network, WLAN names and keys,
passwords, SSH keys, licence keys, the time zone, calibration files, `vendor.bin`.
