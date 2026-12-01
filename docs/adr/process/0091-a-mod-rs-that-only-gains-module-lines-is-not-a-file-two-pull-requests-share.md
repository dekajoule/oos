# ADR 0091: A `mod.rs` that only gains module lines is not a file two pull requests share

- Status: accepted (2026-11-30, by the maintainer)
- Date: 2026-11-29
- Category: process

## Context

AGENTS.md lets the development agent have five pull requests open at once, no two of which change the same file; ADR
0065 takes the files a tool writes out of that rule. A port done in steps (one module per pull request, each built on
the one before) adds one `pub mod <name>;` line to the same `mod.rs` in every step. Under the rule each step waits
until the one before is merged, although the steps meet only in that list. In the last 200 commits of main
(2026-11-20 to 2026-11-29, e612dea7 to f18bf6cf), 15 changed a `mod.rs` and one of them only added module lines; a
port in steps makes that the usual case.

A conflict there is two added lines at the same place. Keeping both resolves it. The compiler checks only half of the
result: a module line without its file, or one written twice, does not build; but a resolution that drops the other
pull request's line builds too, and the module's file then lies on disk uncompiled, its tests silently not run.

## Decision

**A `mod.rs` whose change in a pull request only adds module declarations (`mod <name>;` or `pub mod <name>;`, each
with its attribute lines such as `#[cfg(oos_board = "...")]`, ADR 0067) does not count for the rule that two pull
requests of the agent do not change the same file. A stack of up to five pull requests that each add one module
may be open at once; after a rebase, both declarations are kept, and the agent compares the module declarations of
that `mod.rs` before and after the rebase: every one from either side is still there.** This amends ADR 0065, which
names the files a tool writes; the rest of ADR 0065 stands.

- A pull request that changes anything else in that `mod.rs` (a `use`, a function, a removed or renamed module) still
  counts it as a shared file.
- The limit of five open pull requests is unchanged.

## Alternatives

- **A tool that writes the module lists**, as ADR 0065 did for the index of the records: a second copy of what the
  files on disk already say, and a generated `mod.rs` hides where a module's documentation and `use` lines go.
- **One pull request for the whole port:** far over the 400 lines of a pull request of the agent, and one review for
  every step.

## Consequences

- The steps of a port can be opened one after another without waiting; the one merged later is rebased, both module
  lines kept, and built.
- Nothing checks the rule mechanically; the agent counts the shared files itself, as before.
- A dropped declaration is not seen by the build (see Context); the comparison after the rebase is what catches it.
  A check that every `*.rs` next to a `mod.rs` is declared in it (or listed with its reason) would make it mechanical;
  it is left to a pull request of its own.
- Worth a second look: when other lists turn up that every step adds a line to (the module list of `ui/src/main.rs`,
  a `lib.rs`); they can be added here.

## References

AGENTS.md (The development agent), ADR 0039, ADR 0065.
