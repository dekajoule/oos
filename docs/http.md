# OOS HTTP reference

The web remote of `oos-ui` answers on TCP port 8080 (`--web-port` on a computer; System > Network > Remote services
switches it, [network.md](network.md) 4). Every route is one arm of the `match` in `Http::answer`
(`ui/remote/src/http.rs`, the transport in the crate oos-remote: pages, uploads, key commands) or, asked last, in
`Site::answer` of `site::Ctx` (`ui/src/site.rs`, what the screen answers: its state, the last record, the pictures, an
update package, MCP); the MCP tools are in `site::mcp`. This page lists each of them with what it takes and what it
answers, read from the code. SCPI through MCP is the interpreter of [scpi.md](scpi.md).

Each entry carries one mark of [ADR 0055](adr/code/0055-the-remote-interface-is-stable-and-versioned.md) (the
marks below are its first ones, and the interface has no version query yet):

- **stable**: a client may build on it; a change that can break a client comes only after a deprecation;
- **experimental**: may change or go in any release;
- **internal**: listed so that this page and its check know every route; no part of the interface.

The text of an error message is not part of the interface; its status code is. `tools/http-coverage.py` (layer
`ratchet` of `tools/check.sh`) fails when a route of the two or an MCP tool has no entry here, when an entry
has no mark, when an entry names a route the code does not answer, or when a route has no arm in `methods_of` with
the methods of its entries.

## Requests

- HTTP/1.1, one request per connection: every answer says `Connection: close`. A body is read by its
  `Content-Length` (none: no body); chunked bodies are not read.
- Each route takes the methods in its heading below (`methods_of`): a `GET` route takes `HEAD` too, except `/cmd`,
  whose `GET` does something, and the live pictures `/screen.png` and `/screen.jpg`, whose status, type and length
  are known only once a picture is made; `/update` takes `GET` and `POST`. A `HEAD` gets the head of the `GET` with
  its `Content-Length` and no body, also when it is refused early (403, 413, 503). Another method gets 405 with an
  `Allow` header naming the ones the route takes. Before 0.1.15 only `POST`
  was told apart, every other method was taken as `GET` and a `HEAD` got the body too.
- The route is the path before `?`, as sent (no percent-decoding). Of the query parameters, `name` of
  `POST /waveform` and `c` of `/cmd` are percent-decoded (`+` is a space); `slot` is read as sent, so `slot=%31` is
  refused.
- Answers carry `Content-Type` (not one without a body: the 202 of an MCP notification, a 304), `Content-Length` (not
  a 304, whose length would be that of the picture it stands for) and `Cache-Control: no-store`. Before 0.1.15 a 413
  and a 503 had no `Cache-Control`, and the 202 an empty `Content-Type`. An answer above 48 KiB is sent from a thread of its own on the slow cores, at most two at once. A
  smaller one and the result of an upload go out as the client takes them, from an outbox that the frame
  loop writes from on every pass without waiting (ADR 0066). The connection closes when a client takes nothing for 2 s
  or has not taken the whole answer after 30 s; while eight answers wait, a ninth closes unanswered.
- Every answer holds its room in the reply budget of the remote transports (`oos_system::replies`,
  [ADR 0107](adr/code/0107-the-remote-transports-share-one-reply-budget-per-link-and-in-all.md)) from before it is
  made, when its size is known, until it is sent or its client is given up. Each connection is a link of its own. An
  answer that does not fit beside the others now is 503 `busy, try again`; one larger than a link may hold at all
  (64 MiB and 320 KiB) is 409 `reply too large for the web remote: use Storage on the scope`.
- A refusal before the request is read (403, 413, 431, 503) is written at once and not kept; the connection then
  waits up to 2 s for the client to close its side (16 such connections at most), reading away what it still sends,
  so the close does not reset the connection under the answer. Every refusal is logged (`oos-ui: web remote: 431 to
  <address>: ...`), also the 503 of the live pictures and of busy sender threads, and a route's own refusals (400,
  403 of another site, of `/cmd` or outside `net.allow`, 405, 409) with the method, the route and the reason (the first
  line of the answer); a 404 is not a refusal and is not logged. At most one line a second per
  status, with the number left out written on the next line of that status, or on a line of its own once the status
  has been quiet for a second (`net::RefusalLog`).

Limits (constants at the top of `ui/remote/src/http.rs`):

| What | Limit | Beyond it |
|---|---|---|
| request head | 16 KiB: no more is read before its end is in | 431 |
| body of `POST /update` | 70 MiB | 413 |
| body of `POST /waveform` | 128 MiB (`store::MAX_WAVEFORM_BYTES`) | 413 |
| any other body | 1 MiB | 413 |
| a body above 1 MiB | one at a time (a waveform being parsed counts) | 503 as soon as the head is in |
| requests being read | 8, of them 6 from one client (an IPv4 address, or an IPv6 /64; the IPv4 and IPv6 address of one computer count as two) | 503 at accept |
| new connections taken in one pass | 32, the refused ones among them (`net::MAX_ACCEPTS`, as SCPI, VXI-11 and HiSLIP) | wait in the kernel's backlog for the next pass |
| answers held for clients | the reply budget: 64 MiB and 320 KiB per connection (a live picture counts on the connection that asked for it, the answer to `POST /waveform` on the one that sent the file), about 145 MiB for every remote transport together | 503 when it does not fit now, 409 when it never fits |
| time | 10 s without data, 120 s for the whole request | connection closed, no answer |

### Memory and service bounds

What the server holds and does, per client and in all, from the code of `ui/remote/src/http.rs`, `ui/src/site.rs`
and `oos_system::net`. The server runs in the frame loop and never waits for a client (ADR 0066). Host-only
accounting from the source; nothing here was measured on a unit.

**Request heads.** Before the end of its head is in, no more than 16 KiB of a connection is read; a head that has
not ended there is answered 431. While the connection's request is not complete, every pass copies its head once (to
text, to find the length and the route).

The rows follow the path an answer takes, not its size: every `Body::Later` answer of the program, and the page of
`GET /update`, goes to a sender thread however small it is.

| Stage | Per client | In all | Work in the frame loop | Given back |
|---|---|---|---|---|
| Request being read (`pending`) | Before its head is in: up to 16 KiB. Once the head is in, room for head plus `Content-Length`: up to 1 MiB of body, or one large body up to 70 MiB (`/update`) or 128 MiB (`/waveform`) | 8 connections, 6 from one client; at most one large body among these and the parser (checked when a head comes in) | Up to 2 MiB read per connection and pass (16 MiB for 8), one head copy per pass | Answered, refused, idle 10 s, older than 120 s, closed by the client, or the web remote switched off |
| Waveform being parsed (`wave`) | The whole request, moved to the parser thread without a copy, and the traces the parser makes from it | One. It leaves `pending` when it starts, so 8 new connections can come in meanwhile, none of them with a large body | None while parsing (its own thread, low priority). Then the frame loop puts the traces into the reference slot (`take_upload`, which commits every trace and makes the summary) and answers | When the frame loop has answered. Not when the client goes away, and not when the web remote is switched off: the parse runs to its end and its answer goes to whatever socket is left |
| `POST /update` | The package (up to 70 MiB) as read, then a copy of it in the staged file `/tmp/oos-update.upload`, on tmpfs | One; a second is refused while an update job runs | All of it: the signature and image hash are checked over the whole package, and the staged file is written, before the frame loop goes on | The request when answered; the staged file when the frame loop sees the install job end (`update_poll`). When the job cannot be started, the file stays until the next install job ends |
| Answer in the outbox (`sending`) | Head and body of an answer the server makes itself and keeps at most 48 KiB, with its room in the reply budget | 8 answers waiting; a 9th connection closes unanswered; 503 when the budget has no room | Up to 1 MiB written per connection and pass (`FLUSH_MAX`) | Out, client idle 2 s, not out after 30 s, or the web remote switched off |
| Answer on a sender thread | The whole head and body: an answer above 48 KiB, every `Body::Later` of the program, the page of `GET /update`; its room in the reply budget, reserved before it goes there (a `Body::Later` for its `most`, set to its length once made) | 2 sender threads for the whole process, shared with the live pictures (`ui/src/shots.rs`); one more is 503; the reply budget, 503 or 409 | The body of a `Body::Now` answer is made in the frame loop before it goes there (below) | Written, or a write fails or blocks for 30 s, or the web remote is switched off, which shuts the connections of its senders (`net::SenderGroup`): the thread ends and its room comes back with it |

So in all, apart from the parsed traces and the staged update: 8 requests of up to 1 MiB + 16 KiB each, plus one
large body of up to 128 MiB + 16 KiB of head, either being read or being parsed; about 137 MiB for the requests. The answers are
in the reply budget (at most about 145 MiB, shared with SCPI, VXI-11 and HiSLIP as they take it on).

`tests::a_slow_upload_holds_its_own_room_and_lets_another_client_through` (`ui/remote/src/http/tests.rs`) follows
one slow upload on loopback, with the request deadlines set far out so the time the computer takes does not decide
it. The room is kept for head plus `Content-Length` from the moment the head is in, and the request grows as its
bytes come, never past it. An ordinary client is answered meanwhile. The room is given back when the client goes
away and when the web remote is switched off.

Gaps, each reproducible from the code:

- **A sender thread's time is not bounded.** The 30 s write timeout counts per write call. A client that takes a few
  bytes at least every 30 s keeps its sender thread and the whole body for as long as it reads. Two such clients make
  every large answer and every live picture 503.
- **Some large bodies are made before admission.** `/wave.csv` (up to 2 000 000 points), `/la.csv` and `/wave.bin`
  are made in the frame loop (`Body::Now`) before the server knows whether a sender thread is free or the reply
  budget has room. A 503 or 409 then throws away that work. `/wave.bin` is answered up to the per-link limit of the
  reply budget (64 MiB and 320 KiB with its head), 409 above it.
- **`POST /update` works in the frame loop.** Checking a 70 MiB package and writing it to tmpfs stops the screen and
  the keys for as long as that takes.
- **What outlives the client.** A waveform parse runs on after the client went away and after the web remote is
  switched off. (The sender threads end when the web remote is switched off.)
- **The parsed upload is outside the transport's account,** and **the requests have no byte count**: their bounds
  follow from the constants. The answers do (`Budget::used`), but nothing reports it yet.

Proposal for a following change, with a test for each limit:

1. **Bounded heads:** done (431, `tests::a_head_over_16_kib_is_431_and_no_more_of_it_is_read`).
2. **Pre-admission:** take a sender slot before a large answer is made, and make the record exports `Body::Later`
   from a snapshot of the record, so the frame loop only copies a handle. Test: a site that counts its calls answers
   no export while both senders are held, and the client gets 503.
3. **Bounded refusal for slow readers:** give each sender thread a deadline for the whole answer, as the outbox has
   (`SEND_LIMIT`), with the limits injectable as in `oos_system::net::Limits`. Test: a reader that takes one byte at
   a time loses its sender at the deadline, and the next large answer gets the sender.
4. **The update off the frame loop:** check and stage the package on a thread of its own, and answer when it is done,
   as the waveform parse does. Test: the frame loop's pass stays short while a large package is checked.
5. **Accounting:** for the answers done (the reply budget,
   `tests::the_budget_is_given_back_when_a_reply_is_aborted_or_the_remote_switched_off`); for the requests: keep the
   bytes held per stage (pending, parser, staged update, outboxes, senders) in the server,
   and cancel or forget the parse and the senders' work when the web remote is switched off. Test: with eight
   clients, one of them large, the total stays at or below the figure above and returns to zero after each client's
   completion, disconnect or shutdown.

## Common answers

Every route can answer these; the body is `text/plain`.

409 has one meaning on every route: the scope could not give what was asked, and the body says why. That is either
the route's own reason (a refused package, no record, a record too long for the browser) or the reply budget's (an
answer larger than a connection may hold). Asking again with the scope as it is gives 409 again; a 503 may not.

| Status | Body | When |
|---|---|---|
| 403 | `refused` | a request another site made through a browser (`foreign`, below), on every route |
| 403 | `refused` | `POST /update`, `/mcp` and `GET /report.tar` from a peer outside `net.allow`, when the head is in (body not read) |
| 404 | `not found` | a path that is no route, whatever the method |
| 405 | `method not allowed` | a route asked with a method it does not take; `Allow` names the ones it takes |
| 409 | `reply too large for the web remote: use Storage on the scope` | an answer larger than one connection may hold in the reply budget (also when it comes out larger on a sender thread) |
| 413 | `request too large` | a body above its limit (announced or sent) |
| 431 | `request head too large` | no end of the head in its first 16 KiB |
| 503 | `busy, try again` | a 9th request being read or a 7th from one client, a 2nd body above 1 MiB or waveform upload, a 3rd answer above 48 KiB, a 9th picture asked, an answer the reply budget has no room for now |

**Foreign** (`foreign` in `ui/remote/src/http.rs`): a request is refused when its `Host` names the scope neither by an
address nor by `localhost`, a single label or a `.local` name (DNS rebinding); when it has an `Origin` whose host and
port differ from `Host`; or when `Sec-Fetch-Site` is `cross-site` or `same-site`, except for a `GET` of `/`,
`/style.css`, `/update` and `/lxi/identification`, which a link may open. A client that sends neither `Origin` nor
`Sec-Fetch-Site` (curl, a script) is never foreign.

**net.allow** ([network.md](network.md) 6, `ui/system/src/netacl.rs`): without a list this network only, as the firewall
(link-local and the networks the scope is on); loopback always is. Each request is checked, so a change of Allowed counts
from the next one. Only `POST /update`, `/mcp` and `GET /report.tar` look at it; the firewall of the scope applies to
every port.

## Routes

The status of an answer is chosen in `Http::answer`, by the route that makes it (before 0.1.15 it was read back from the
body's text): 400 for a request that is wrong in itself, 403 `refused`, 404 `not found`, 409 where the route says
the body is why it failed (`Site::answer`), 202 for an MCP notification, else 200.

### `GET /`

- Mark: **internal**
- Request: nothing.
- Answer: 200 `text/html; charset=utf-8`, the page of the web remote with its script (`PAGE`). Its script uses
  `/style.css`, the pictures, the downloads, `/stamp`, `/ui-state`, `/cmd` and `POST /waveform`.
- net.allow: no.

### `GET /style.css`

- Mark: **internal**
- Request: nothing.
- Answer: 200 `text/css`, the style sheet of the page and of the update page (`STYLE`).
- net.allow: no.

### `GET /screen.png`

- Mark: **stable**
- Request: optional header `If-None-Match` with the `ETag` of the picture the client has.
- Answer: 200 `image/png` with an `ETag`, the screen (60 to 175 KB). A client without the newest picture gets it at
  once when it is at most 300 ms old, else after a fresh copy. A client that has the newest one waits until the
  screen changes, at most 2 s (long poll), then gets 304 with no body, written in one write that does not wait (a
  head of under 200 bytes, which the empty send buffer takes). 503 while 8 requests wait for a picture or
  two large answers are being sent.
- Limits: pictures are made off the frame loop, only of a changed screen, at most 20 a second (`Shots`,
  `ui/src/shots.rs`).
- net.allow: no.

### `GET /screen.jpg`

- Mark: **stable**
- Request: as `GET /screen.png`.
- Answer: as `GET /screen.png`, the picture as `image/jpeg` from the video encoder (`ui/src/vpu.rs`). Where there is
  none, or after it failed (tried again after 60 s), the answer is `image/png`: the `Content-Type` says which.
- net.allow: no.

### `GET /screen.bmp`

- Mark: **stable**
- Request: nothing.
- Answer: 200 `image/bmp`, the screen as a 24-bit BMP (1.8 MB), made at the request (`bmp` in
  `ui/src/scpi/display.rs`, the picture of `:DISPlay:DATA?`): the screen is copied in the frame loop and encoded
  and sent on one of the two sender threads of the large answers (before 0.1.15 it was encoded in the frame loop).
  No `ETag`. 503 while two large answers are being sent.
- net.allow: no.

### `GET /wave.csv`

- Mark: **stable**
- Request: nothing.
- Answer: 200 `text/csv; charset=utf-8`, the last record as Storage > CSV writes it (`store::wave_csv`): a header
  `Time (s),CH1 (V),...` with the channels that are on, then one row per sample, the time as `%.9e`. 409
  `text/plain`: `No waveform yet`, or a record above 2 000 000 points (`WEB_CSV_MAX`), which goes as `/wave.bin`.
- net.allow: no.

### `GET /wave.bin`

- Mark: **stable**
- Request: nothing.
- Answer: 200 `application/octet-stream`, the last record in the binary form of Storage (`store::wave_bin`, `OOSW`
  and its header as [First Steps](../wiki/First-Steps.md#saving) describes it). 409 `text/plain`: `No waveform yet`.
- net.allow: no.

### `GET /la.csv`

- Mark: **stable**
- Request: nothing.
- Answer: 200 `text/csv; charset=utf-8`, the logic lines of the last record (`store::la_csv`): a header `Time
  (s),D<n>,...` with the lines shown, a row at the start of the record and one for every change, `0` or `1` per line,
  and a last row at its end. 409 `text/plain`: `No logic analyser record` (none, or the logic analyser is off).
- net.allow: no.

### `POST /waveform`

- Mark: **stable**
- Request: query `slot`, 1 to 10, the reference R1 to R10; `name`, the file's name for the display (its last path
  part, without control characters, at most 128 characters; `waveform.csv` without one). Body: the file as it is, any
  `Content-Type`; the formats `store::parse_wave` recognises by their header (`ui/store/src/import.rs`).
- Answer: `text/plain; charset=utf-8`. 200 `Loaded <name> into R<n>. ...` with a hint for the next step. 400 without
  a slot from 1 to 10 (409 before 0.1.15); 409 for a file that is refused, or when the session changed during the
  parse; the slot chosen before stays either way. 503 while another upload is parsed. The file is parsed on a thread
  of its own and the answer comes when the frame loop has taken the traces (seconds for a large file). Nothing is
  written to storage.
- Limits: 128 MiB.
- net.allow: no.

### `GET /ui-state`

- Mark: **experimental**
- Request: nothing; a `POST` gets 404.
- Answer: 200 `application/json`, one object (`Ui::workflow_state`, `ui/src/ui/workflow.rs`): `mode` (`live`,
  `reference`, `sim`), `running`, `busy` (SIM generating), `measurementBusy` (booleans), `source` (`CH<n>` or
  `R<n>`), `captures` (a number), `status` (`TRIGGERED`, `WAIT`, `AUTO`, `STOP`), `gate` (`screen`, `full-record`).
- net.allow: no.

### `GET /stamp`

- Mark: **experimental**
- Request: nothing.
- Answer: 200 `text/plain`, the scope's local time as `YYYYMMDD-HHMMSS` for the names of downloads
  (`Ui::file_stamp`); an empty body while the clock was not set in this boot ([network.md](network.md) 3).
- net.allow: no.

### `GET /report.tar`

- Mark: **experimental**
- Request: nothing.
- Answer: 200 `application/x-tar`, the problem report ([report.md](report.md),
  [ADR 0120](adr/system/0120-a-problem-report-is-a-redacted-bundle-the-scope-never-sends.md)): an uncompressed tar
  with the folder `oos-report/` (`report.json`, `report.txt`, `screen.png`, `SHA256SUMS`), at most 2 MiB, every line
  through the one redaction. The report is gathered in the frame loop; the screen is copied there, and the picture is
  encoded and the tar packed on one of the two sender threads of the large answers. The picture is the frame already
  drawn (with System > Graphics = GPU the one read back last), not one drawn for the report as the menu's report is,
  and may be of a state a frame or more before the screen's now. No screenshot, with a note, when that picture or the
  screen now shows what identifies the unit (a page with addresses or names, a dialog), or when System > Network >
  Show address was on for that picture or is on now: its top bar may hold the address. A request within a second of
  the last report gathered for a remote request (this route or `:SYSTem:REPort?`) takes that report again; whether
  it gets a screenshot is decided for each request, so repeated requests cost the frame loop one gather a second at
  most. 503 while two large answers are being sent. Nothing is written on the scope.
- net.allow: yes (403 `refused` outside it): the report says what the scope runs and how it is set.

### `GET /cmd`

- Mark: **experimental** (`tap` and `drag` name points of a screen whose layout changes)
- Request: query `c`, once or more, each a front-panel command of `ui/src/cmd.rs` that `cmd::remote_ok` lets
  through: `key <name|0xNN>`, `knob <name> <+n|-n|push>`, `tap <x> <y>`, `drag <x0> <y0> <x1> <y1> [hold]`,
  `workflow live|sim|load|measure|settings`.
- Answer: 200 `text/plain` `ok`; 403 `refused` when one `c` is another command, and then none of them runs (before
  0.1.15 the ones let through ran anyway). The commands of an `ok` run in the frame loop after the answer; `ok` says
  they were taken, not what they did. Without `c`: `ok`.
- net.allow: no (keys and knobs, ADR 0025).

### `GET /lxi/identification`

- Mark: **stable**
- Request: nothing.
- Answer: 200 `text/xml`, the LXI identification (LXI Device Specification 2011, 10.2; `lxi_identification`):
  manufacturer `OOS`, the unit's model as `*IDN?` names it (before 0.1.15 always `DHO924S`), serial number `0`,
  firmware `oos-ui <version>` with the version of the oos-ui that runs (up to 0.2.3 always `oos-ui 0.0.0`), and an
  instrument address per service offered: `TCPIP::INSTR` (VXI-11), `TCPIP::<port>::SOCKET` (the SCPI socket),
  `TCPIP::hislip0[,<port>]::INSTR` (HiSLIP). LXI version 1.5.
- net.allow: no.

### `POST /mcp`

- Mark: **stable**
- Request: one JSON-RPC 2.0 message (no batch), Model Context Protocol over streamable HTTP with plain JSON answers:
  no session, no event stream. Methods: `initialize` (answers the `protocolVersion` asked, `2025-06-18` without one,
  capability `tools`, `serverInfo` `oos-ui` and its version), `ping`, `tools/list`, `tools/call` with the tools below.
  `POST` only: another method gets 405 (before 0.1.15 any method was taken alike, and a `GET` got the parse error).
- Answer: 200 `application/json`, the JSON-RPC answer; errors as JSON-RPC errors with status 200: -32700 parse error,
  -32601 method not found, -32602 unknown tool. A message without `id` (a notification) gets 202 with no body
  and no `Content-Type`.
- Limits: 1 MiB.
- net.allow: yes, as soon as the head is in, for every method.

### MCP tool `scpi`

- Mark: **stable**
- Request: argument `command`, a string: one SCPI program message (commands separated by `;`) for the interpreter
  (`Scpi::exec_message_checked`, [scpi.md](scpi.md)); a missing one is an empty message.
- Answer: one `text` content item: the answer of the queries, `ok` for a message without a query, an empty text for a
  query that answers nothing, `(binary response)` for an answer that is not UTF-8. A message that waits on `*OPC?`
  answers `isError: true` with a text, queues error -221, and drops the commands after it (the ones before it ran).

### MCP tool `screenshot`

- Mark: **stable**
- Request: no arguments.
- Answer: one `image` content item with `mimeType` `image/png` and the base64-encoded PNG in `data`. On a scope,
  a request is eligible for the next panel frame submitted after the frame loop accepts it, including a frame drawn
  on the CPU. Earlier submissions and independent HDMI frames cannot satisfy the request. Requests taken by the
  same submission share its pixel snapshot. In desktop mode the screenshot uses the canvas at the call.
- The PNG is encoded and sent on a background HTTP sender. On a scope, two screenshot requests can hold panel
  capture slots, including requests encoding a completed snapshot. When both slots are occupied, the call returns
  HTTP 200 with JSON-RPC error `-32000` and message `panel capture busy`. If both shared HTTP senders are busy when
  a response needs one, the server returns HTTP 503 with `busy, try again`.
- A cancelled capture, such as a renderer change or a lost submission, returns HTTP 200 with JSON-RPC error
  `-32000` and message `panel capture unavailable`. The same error is returned if the sender waits five seconds
  without receiving pixels. A new call can request a fresh capture.
- Scope capture behaviour is not yet verified on hardware.

### `GET /update`

- Mark: **internal**
- Request: nothing.
- Answer: 200 `text/html; charset=utf-8`, the update page: the state that `oos-update status --quick` prints, the
  result of the last job (`Ui::update_status`, `Ui::update_last`, `ui/src/ui/update.rs`), and the upload form
  (`update_page`, `ui/remote/src/http.rs`). The page is made and sent on one of the two sender threads of the large
  answers, since the state comes from a program that takes a while; 503 while both are busy. A program that has
  not answered after 10 s is stopped, and the page says so in place of the state. Before 0.1.15 it was
  made in the frame loop, and the screen stood still while `oos-update` ran.
- net.allow: no.

### `POST /update`

- Mark: **stable**
- Request: body: a signed package (`.oosupd`, [update.md](update.md)) as it is, for example `curl --data-binary
  @oos-dev.oosupd http://<scope>:8080/update`.
- Answer: 200 `text/plain` that says what happens (`signature ok, installing build ...`, or the start by kexec), and
  on its second line the package's provenance (`provenance: release v... of dekajoule/oos`, or that it is not a
  release, [update.md](update.md#release-statement)), or 409 `REFUSED: <reason>` (status 200 before 0.1.15) when a job
  runs, the signature or the image hash does not hold, the release statement is false, the scope takes only releases
  and this is none, or the package cannot be written or `oos-update` started (`Ui::update_upload`). The signature is
  checked before anything is written.
- Limits: 70 MiB.
- net.allow: yes, as soon as the head is in.
