# ADR 0107: The remote transports share one reply budget, per link and in all

- Status: proposed
- Date: 2026-12-07
- Category: code

## Context

The web server, SCPI on TCP, VXI-11 and HiSLIP each bound what they read and how many clients they serve (ADR 0066:
8 connections each, `FLUSH_MAX`, `SEND_STALL`, `SEND_LIMIT`), but none counted the memory their replies hold while
they wait for a client. One SCPI answer may be 64 MiB (`net::RESP_MAX`); a VXI-11 link may queue two; the web server
sent `/wave.bin` of any size the last record had, and held each large answer whole on a sender thread until its
client took it. Several slow clients asking for large replies at once could add up to hundreds of MiB, on top of the
acquisition's working set, which docs/memory.md sizes up to about 1.2 GiB under the RSS warning at 1.5 GiB (ADR 0095).

A fork of OOS bounded the web server's intake and reserved memory for replies in its release v0.2.2, on an async
runtime that main does not have (ADR 0066 keeps the services in the frame loop, ADR 0013 the dependencies to `libc`).
The two teams agreed on the contract: one aggregate and per-link account of reply memory, shared by every remote
transport, apart from the acquisition's own accounting, inside the existing process.

## Decision

**Every reply of a remote transport holds room in one account of the process (`oos_system::replies`), reserved at
its length before it is queued (a reply built off the frame loop: at a bound before it is handed on) and given back
when it is sent, its client is given up or the service is switched off. The account
has a limit per link (one client: an HTTP connection, an SCPI connection, a VXI-11 link, a HiSLIP session) and one for
all links together; a reply over the per-link limit is refused as too large, a reply that does not fit now is
refused as busy or delayed.**

- The limits: `LINK_MAX`, the longest interpreter answer with its framing (64 MiB and 320 KiB: 256 KiB for HiSLIP's
  headers on messages of 4 KiB, 64 KiB beside), and `TOTAL_MAX`, two of those and 16 MiB beside them (about 145 MiB).
- The API: `shared().link()` per client; `Link::reserve(bytes)`, `Reservation::resize`; dropping the `Reservation`
  gives the room back. An answer the frame loop makes at once (SCPI, VXI-11, HiSLIP, the web server's pages and
  exports) reserves its exact length, with its framing, once it exists and before it is queued, never `RESP_MAX` as a
  bound: two large replies held by slow clients would otherwise leave every query of every transport busy, even
  `*IDN?`. Only an answer built off the frame loop (a picture encoded on a sender thread) reserves a bound before it is
  handed on and resizes to its length once built. With replies reserved at their length, the 16 MiB beside two of the
  longest always hold the short ones. `Refused::TooLarge` never
  fits (HTTP 409); `Refused::Busy` fits later (HTTP 503; a transport that can wait keeps the request for a later pass).
- The web server keeps it from this record on; SCPI, VXI-11 and HiSLIP take it on in their own changes.
- The account is not the acquisition's: records, queues and the RSS guard of docs/memory.md do not count in it, and
  a reply does not count there.

## Alternatives

- **A limit per transport.** Four limits that each look small add up to four times as much; a client of one
  transport could not use room another leaves free.
- **Counting replies against the RSS guard (ADR 0095).** It acts on the whole process after the fact (warn, stop the
  acquisition); a reply refused before it is built costs nothing and tells the client why.
- **The fork's async runtime with credits.** A dependency beyond `libc` and a second way to run the services
  (ADR 0013, ADR 0066); the account itself does not need it.

## Consequences

- A client gets a defined answer when the scope cannot hold its reply: 409 or 503 on the web remote, where it used to
  be answered whatever it cost.
- **Behaviour change, for the maintainer:** `GET /wave.bin` of a record over 64 MiB (with its head) was answered in
  full and is now 409 `reply too large for the web remote: use Storage on the scope`; Storage on the scope writes such
  records. The other routes stay below the per-link limit (pictures up to 1.8 MB, `/wave.csv` up to 2 000 000 points).
  In practice the case is unreachable from the web page today: `/wave.bin` is the screen record, not the whole memory;
  on the DHO924S it was 14,440 bytes at 25 M and at 50 M memory depth (verified on the unit, 2026-12-07), so the 409
  could not be provoked there. Decided 2026-12-07: kept; the 409 above the per-link limit stays (practically
  unreachable from the web page today, protects memory).
- A transport keeps the `Reservation` with the reply (beside its `Outbox`, or on the sender thread) and must not build a
  large reply before it has reserved it. Where a reply is made before its size is known (the web server's record
  exports, made in the frame loop), the bytes exist before the refusal; docs/http.md lists that as a gap.
- The limits are constants; a unit that runs out of memory with them, or a client that is refused with plenty free,
  is the reason to look again.

## References

`ui/system/src/replies.rs`, `ui/system/src/net.rs` (`answer_in_background`), `ui/remote/src/http.rs`,
`ui/src/shots.rs`; docs/http.md ("Memory and service bounds"), docs/network.md 4, docs/memory.md; ADR 0013, 0064, 0066,
0095.
