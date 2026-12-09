# ADR 0109: A remote query whose answer is not ready yet parks its program, bounded, with no reply room

- Status: proposed
- Date: 2026-12-07
- Category: code

## Context

Some remote queries read a result that is computed off the frame loop: the Bandwidth facts of a record longer than
the frame loop may measure (`:BANDwidth:ITEM?`, more than 65536 samples), and the measurements of a deep record on
the measurement worker (`:MEASure`). Answering such a query at once leaves two bad choices: compute the result on the
frame loop, an unbounded scan of a record of up to millions of samples inside one frame, or answer 9.9E37 (or the
value of an earlier record) although the result would be there a moment later. The interpreter already lets a
program wait without holding the frame loop: `*OPC?` parks it until its operation ends (`scpi::Program`, the
transports keep it and poll it again), and the reply budget (ADR 0107) accounts for the answers a program holds.

## Decision

**A query whose answer is a result still to come for the record it asks about parks its program as `*OPC?` does, on a
`ui::QueryFence`, through the existing program lifecycle: no new queue, no thread, and the frame loop never waits.**

- What the query reads names the result it needs by an exact key (for the Bandwidth fold: source, hardware stamp,
  the samples by identity, bins and hint), and the result is asked of its worker. The fence holds that key, never
  samples.
- Each pass of the transport only asks whether that result is still to come. When it is there the query runs again
  and answers the value of exactly that key: the record it asked about first, also when newer captures came meanwhile
  (in RUN a fold of a deep record takes longer than a frame, so a query that followed the newest record would never
  answer). It moves to the newest record, in the time left, when the relevant settings change or the samples it asked
  about disappear before their fold goes out. In STOP, a whole retained raw channel capture keeps its sample identity
  and interval across acquisition setting changes. An existing fold keeps its original key, including its hardware
  stamp. Changing the test's bins or hint requires a new fold. Retention ends on RUN, clearing the capture, an
  ineligible replay (roll or scan time base, logic analyser on or segmented recording), or showing a history record.
  Bandwidth then measures the record shown.
- It is bounded: at most 3 s of the screen's clock (`QUERY_WAIT`, `Ui::now`, which the tests set), then the query
  answers what there is, 9.9E37 for the missing value. At most 8 results wait to be computed and 8 finished ones are
  kept, keys and values only; the oldest gives way.
- A result a query waits for goes before one a page computes on the same worker: the page's computation of another
  record stops and runs again after the query's, and a page that waits for the same record takes the query's result.
  A computation a query waits for (the page's of the record the query asked, or a query's the page took) never stops
  for another query. So a query waits for one computation, not for the page's and then its own. After its computation
  stopped, the page shows a query's result of its source and settings, also when a newer record came meanwhile, so a
  client that polls in RUN does not keep the page from showing a result. The bound holds only while one
  computation fits into it: the Bandwidth fold of a 10M record took about 4.9 s on the DHO924S before its sine fit was
  made faster (verified on the unit, 2026-12-07); the time after it is not yet verified on hardware.
- It holds no reply room while parked: a query parks only while its program holds none (nothing answered before it
  in its message); after an answer in the same message it answers at once.
- On raw TCP a client that closed its sending side gets the answer within the bound; one that closed completely
  looks the same to a read and is dropped once its answer is due, at most 3 s later, holding no reply room meanwhile.
  Over VXI-11 and HiSLIP the parked program waits on the link or session as `*OPC?` does there, and goes with it when
  the link or session is closed or cleared. The MCP tool does not wait: it answers at once, and the result is still
  asked for, so a repeat can read it.
- A new kind of such result is a new arm of `Awaited` (scpi_operations.rs). The second is `:MEASure:ITEM?`
  (`Awaited::Measure`): a channel's value is only of a capture of the settings asked of the hardware now. In RUN on
  the hardware, a record whose frame was captured under another settings stamp, settings the next step has yet to
  publish, or a `:SINGle` not yet armed make the query wait for a newer capture. A pair record held between raw ones
  (the live compression, a deep record) shows the value of the last raw record: that record's stamp is the one
  checked, and the query waits for the next raw record (the raw window of a deep record comes once per
  `deep::period`, longer than the 3 s for a large window: then 9.9E37). In STOP the record shown is measured, also
  when a setting changed since the STOP: the guarantee is one of RUN, and a view read again in STOP is no capture of
  the settings it is read under. A capture's stamp is part of the measurement key, so a value of a capture of
  settings left never stands in for the new ones. A value still on the measurement worker is then waited for, unless
  the last value of the same settings stands in (RUN), or the record is replaced faster than the worker answers and
  keeps no earlier value (a running roll or scan, a row with its own levels in RUN): those answer at once, as before.

## Alternatives

- **Compute on the frame loop at once.** Unbounded on a deep record; it stalls the screen and every other client.
- **Answer 9.9E37 at once beyond a bound, and the result only when a page computed it.** No frame loop cost, but a
  remote client depends on which page is open; the owner decided against this loss of availability.
- **A queue of waiting queries beside the programs.** A second lifecycle to bound and to close with the client; the
  parked program already is that state, bounded by the transports' limits.
- **Hold the reply room of earlier answers while parked.** Would let one slow result keep others from the reply
  budget; a query after an earlier answer in its message answers at once instead.

## Consequences

- A long-record `:BANDwidth:ITEM?` takes up to 3 s instead of costing the frame loop the whole scan. A client whose
  timeout is shorter (many VISA libraries default to 2 s) must raise it, or it reads that late answer as the reply to
  its next query.
- A query put after another answer in its message does not wait; the docs say to put it first.
- Every waiting result needs an exact key and a worker that can be asked for it; a result without identity (a screen
  record without its frame) cannot be waited for.
- Worth a second look when a client needs longer waits, or when many queries of different keys wait at once and the
  worker becomes the bottleneck.

## References

- `ui/src/ui/scpi_operations.rs` (`QueryFence`, `Awaited`, `Ui::query_scope`), `ui/src/scpi.rs`
  (`Program::parked`, `Scpi::exec_or_wait`), `ui/src/ui/bwtest_fold.rs` (the Bandwidth fold and its key),
  `ui/src/ui/facts.rs` (`Ui::fact_meas`), `ui/src/ui/analysis/measure.rs` (`Ui::measured_capture_current`).
- ADR 0107 (the reply budget), `docs/scpi.md` (Bandwidth, `:MEASure:ITEM?`), `ui/src/scpi/tests/bandwidth.rs`,
  `ui/src/scpi/tests/measure.rs` (`fence`).
