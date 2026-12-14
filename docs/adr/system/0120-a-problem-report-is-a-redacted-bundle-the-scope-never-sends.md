# ADR 0120: A problem report is a redacted bundle on the scope; the scope never sends it

- Status: proposed
- Date: 2026-12-11
- Category: system

## Context

A bug report about a scope needs facts a person cannot easily copy off the screen: the version and build, the model,
the FPGA image, the settings, the end of the log, the counters of the pipeline, a crash the start archived
([docs/boot.md](../../boot.md#crash-archive)). Today they are asked for in the issue one by one, over SSH, and some
reports never get them. The same files hold what must never be published: the serial number, the MAC address, the
addresses and the name on the network, WLAN names and keys, the SSH password and keys
([AGENTS.md](../../../AGENTS.md), "Never"). The tree depends on `libc` and the update's cryptography and inflate only
([ADR 0013](../process/0013-no-vendor-code-only-libc.md),
[ADR 0105](../process/0105-the-update-checks-signatures-and-inflates-with-vetted-crates.md)).

## Decision

The scope makes a problem report as one file that the person attaches to an issue themselves: an uncompressed tar of
`report.json` (schema `oos-report`, version 1), `report.txt`, the screenshot `screen.png` and `SHA256SUMS`, at most
2 MiB, its format in [docs/report.md](../../report.md). Every line enters the report through one redaction
(`ui/system/src/report/redact.rs`): the private words of the unit wherever they stand, addresses, names on a network,
time zones and key-shaped words by their form, the values of private keys of `system.conf` and the setup. The
screenshot is left out while a page or a dialog shows what identifies the unit. Nothing on the scope sends the report:
there is no upload, no automatic transfer, and the report says where a person can file it. The control command
`report <path>` writes only below `/oos/reports` and the stick ([ADR 0009](../hardware/0009-areas-oos-never-writes.md)).

It comes in three steps, each a pull request of its own: the bundle with the redaction and the control command
`report <path>`; Report a problem in the System group of the start menu, which shows what the report holds and saves it
on a USB stick or under `/oos/reports`; the download from the web page and SCPI behind their Remote services switches
([ADR 0025](0025-remote-services-are-bench-lan-services.md)).

## Alternatives

- **An upload to GitHub from the scope** (a device-flow login, a token on the card): a secret on the card and a
  network path out of the bench LAN, for a step a person does in a minute with a browser. Left out of this step; worth
  a look again only with a way that needs no secret on the scope.
- **A compressed archive** (gzip, zip with deflate): would need an encoder the tree does not have; the text is small
  and the screenshot is a PNG, already compressed.
- **Redaction where each section is gathered**: every new section would have to remember it. One function on the way
  in, with a hostile-input test ([ADR 0047](../process/0047-parsers-of-outside-input-have-hostile-input-tests.md)),
  keeps a new section safe by default.
- **Leaving out whole files** (no log, no settings) instead of redacting: the log and the settings are what a report is
  for.

## Consequences

- A new section only calls `Report::add` or `Report::add_conf`; it cannot bypass the redaction. A key of
  `system.conf` that holds a name, an address or a secret falls under the private keys by its prefix or a part of its
  name (`net.`, `ssh.`, `wlan.`, `pass`, `key`, ...); a new key of another shape is added there.
- The redaction removes more than it must: a word shaped like a serial number, a hash or a MAC address without
  separators is removed too, every dotted name with a word of letters at its end is taken for a name on a network
  unless it is a file name, a setting or one of a few public names, and an IPv4 address keeps its first two numbers
  only in the private ranges. A report is for reading, not for replaying.
- The screenshot is a picture and cannot be redacted line by line: the top bar shows no address in it, whatever
  Show address says, and it is left out while one of the pages that show addresses, names, WLAN networks, the SSH
  login or the time server is open (`IDENTITY_PAGES` in `ui/src/ui/report.rs`, which a test keeps complete), or a
  dialog (System info, About) or the WLAN keyboard. What another page shows is in the picture as on the screen;
  `report.txt` says so and claims the absence of private data for its text parts only.
- The time is kept to the hour in UTC; the time zone and the time server are removed, so the report does not say
  where the scope is.
- The schema has a version: a field that changes its meaning raises it.

## References

`ui/system/src/report.rs` (format, readers of the system's files), `ui/system/src/report/redact.rs` (the redaction), `ui/src/cmd/report.rs` (the sections
of the running scope), `ui/src/ui/report.rs` (the private words), [docs/report.md](../../report.md),
`.github/ISSUE_TEMPLATE/bug.yml`.
