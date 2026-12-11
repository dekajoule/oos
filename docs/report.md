# Problem report

A problem report is one file a person attaches to an issue
([ADR 0120](adr/system/0120-a-problem-report-is-a-redacted-bundle-the-scope-never-sends.md)). The scope makes it and
keeps it; it never sends it anywhere. Host-tested; not yet verified on hardware.

## Making one

- The control FIFO and host scripts (`ui/src/cmd.rs`): `report <path>` makes the report of the next picture and
  writes it to `path`; the log gets a line `oos-ui: report <path>: <bytes> bytes, sha256 <hex>`. The write takes the
  checks of every save (no link, no device, `store::write_durable`). While Power off or Restart closes the card, the
  report is refused like a screenshot.

## The file

An uncompressed tar (ustar), `<stem>.tar`, with one folder `<stem>/`:

| File | What |
|---|---|
| `report.json` | the report for a program (below) |
| `report.txt` | the same for a person, with the address to file it at the end |
| `screen.png` | the screen of the frame the report was made in; left out above 1 MiB or when the file would pass 2 MiB |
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
| `notes` | what the report left out, and why |

## Redaction

Every line passes one function (`Redact` in `ui/system/src/report.rs`) on its way into the report:

1. The private words of this unit, wherever they stand and in any case: its serial number, its MAC addresses (also
   with dashes and without separators), its name on the network and its host name, its addresses, the names of the
   WLAN networks it knows or sees, the SSH password. Each becomes `<removed>`.
2. IPv4 addresses: in a private range (`10.`, `172.16.` to `172.31.`, `192.168.`, `169.254.`, `127.`, `0.`) the first
   two numbers stay (`192.168.x.x`), any other becomes `x.x.x.x`; a port stays. IPv6 addresses become `x:x::x`, MAC
   addresses `xx:xx:xx:xx:xx:xx`.
3. Names ending in `.local`, words of capitals and digits shaped like a serial number, and runs of 24 or more base64 or
   hex characters (keys, hashes, passwords) become `<removed>`.
4. In `system.conf` and the setup, a key that starts with `net.`, `ssh.`, `wlan.`, `wifi.` or `eth.`, or whose name
   holds `pass`, `psk`, `secret`, `token`, `key`, `ssid`, `serial`, `licen`, `mail`, `host`, `mac` or `server`, keeps
   its name and loses its value.

The screenshot is taken with the top bar showing no address, whatever System > Network > Show address says; what a
menu or a page shows is in the picture as it is on the screen.

Never in a report: serial numbers, MAC and IP addresses, names on the network, WLAN names and keys, passwords, SSH
keys, licence keys, calibration files, `vendor.bin`.
