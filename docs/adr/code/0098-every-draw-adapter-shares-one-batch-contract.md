# ADR 0098: Every draw adapter shares one batch and ownership contract

- Status: accepted (2026-12-02, by the maintainer)
- Date: 2026-12-01
- Category: code

Amends ADR 0059's adapter/newest contract. Extends ownership through ADR 0074 without changing its dependency or
hardware-policy boundary. Keeps ADR 0083.

When this record is accepted, ADR 0059 becomes "accepted, amended by ADR 0098".

## Context

The dense and sparse `fork` views on the stock image, main against the candidate, remain to be measured with
`tools/device-bench.py`. The [plan](../../draw-pipeline-plan.md) holds the benchmark status and proposed migration.

The existing Batch decision removes a selector, not the need for distinct exact adapters. Source transport and reader
storage also have different lifetimes. The principle below does not introduce a protocol or claim a hardware trial.

## Decision

Every acquisition contribution, including native sparse interpolation, dense, decoded fallback and one-record work,
follows the same batch identity, completion, exactness and accounting contract. Separate bounded ownership lifetimes let
source service and readers progress without changing that contract.

- Sparse is a supported native adapter, not an exception outside the pipeline. Its interpolation, channel phase, trigger
  refinement, weights and pixels equal its portable reference. Dense routing thresholds do not select a second
  lifecycle. Dots, pairs, Average and zoom retain their own required semantics.
- Every required record, channel, band and chunk completes before batch publication. The newest record draws exactly
  once inside that batch. A separately owned waveform tap serves measurements, decoders, history and exports without a
  second drawing contribution. Single and stopped one-record work may complete immediately through the same API. Reader
  demand is not a new acquisition.
- Capture identity, applied calibration, layout/time geometry, correction and refinement provenance travel with
  immutable inputs. Drawing and record consumers cannot silently disagree about the same capture. A changed mapping
  rejects old contributions once; empty or wrong-slope work cannot clear a valid same-view picture.
- Transport, owned samples, retained records, contributions and presentation have distinct bounded owners. Reserve
  capacity before production, release only after the last reader and device operation retires, and block START if
  teardown cannot prove ownership. A retained input pays for its full live allocation.
- Stop/read/rearm sources and continuous sources have different board-owned admission and credit-return policies. Both
  obey the same reservations, immutable input and completion contract. Shared code assumes neither a register protocol
  nor that transport may stay pinned until a screen refresh.

Tests delay each channel, newest record and chunk, compare adapters on identical inputs, and inject view changes, full
pools, late device output and failed release. They check one drawing credit, one terminal outcome, exact pictures,
bounded ownership and no early reuse. Concrete source sequences, representations, recovery constants and retention UI
belong in the plan and protocol documents.

## Alternatives

A dense-only contract leaves the worst sparse cells outside acceptance. A separate newest drawing route breaks
complete-batch visibility. Sharing transport storage with every retaining reader couples acquisition to an unbounded
consumer lifetime. Removing fallbacks before proving replacements loses supported semantics.

## Consequences

Keep serial drawing as the reference adapter and the released Batch command behavior. Adapters may have different
representations but share one barrier and ledger. Changes to weights, interpolation, Average order or picture semantics
need a named change and proof; no float tolerance excuses a changed trace. Revisit if the contract cannot express a
supported mode without changing meaning. The proposed 0088 amendment owns scheduling and overload; this record creates
no independent grant or budget.

## References

ADR 0014, ADR 0032, ADR 0059, ADR 0074, ADR 0083, ADR 0088; [draw-pipeline plan](../../draw-pipeline-plan.md).
