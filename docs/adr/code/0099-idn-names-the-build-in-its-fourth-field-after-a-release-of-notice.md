# ADR 0099: `*IDN?` names the build in its fourth field, after a release of notice

- Status: accepted (the maintainer waived the notice period on 2026-12-09)
- Date: 2026-12-02
- Category: code

Amends ADR 0023 (the form of `*IDN?`) and ADR 0055 ("`*IDN?` keeps its form") for this one field.

## Context

Two builds of one release answer the same `*IDN?`: `OOS,<model>,<serial>,oos-ui <version>`. A remote tool, a bench
run or a bug report cannot tell which image runs, although every image carries its build in `/etc/oos-build` and
shows it on the start-up screen, System > Update and About. The fork release v0.2.2 of yottabytesolutions/oos names
the build inside the fourth field. The maintainer chose that place (2026-12-02) over a query of its own.

ADR 0055 makes the answer of `*IDN?` stable and says it keeps its form; a changed answer format of a stable entry
raises the interface's MAJOR version and comes only after the entry was announced for at least one release.

## Decision

From the release after the one that announces it, the fourth field of `*IDN?` is `oos-ui <version> build <build>`:
the first word of `/etc/oos-build`, kept to letters, digits and `-._`, so the answer keeps four fields. Without a
build file (a computer, a test) the field stays `oos-ui <version>`. The release that announces it says so in the
reference and in `CHANGELOG.md`; the change itself raises the interface's MAJOR version once the version of ADR 0055
exists, and is the only change of `*IDN?` this record allows.

## Note, 2026-12-09

The maintainer waived the release of notice and put the change in as the default on 2026-12-09, in the same pull
request that accepts this record. No release since the plan came out except v0.2.3, whose `*IDN?` is unchanged, so no
release has announced it. The interface version of ADR 0055 does not exist yet, so there is nothing to raise: its
first version, 1.0, takes the answer as it is now. The line in `changelog.d` says what changed.

## Alternatives

- **A query of its own (`:SYSTem:BUILD?`)**, leaving `*IDN?` unchanged: no client breaks, but every tool that logs
  the identity has to ask a second, OOS-only question. The maintainer chose the identity itself.
- **The build in the third field, the serial:** the serial is the unit's, and a tool that reads it would get
  something else.

## Consequences

A client that reads the version from the fourth field takes its second word, not the rest of the field; the reference
and the changelog say so a release ahead. Bench runs and reports name the image exactly. The build is read once
(`oos_system::system::running_build`), so the query reads no file.

## References

ADR 0023, ADR 0055; the fork release v0.2.2 of yottabytesolutions/oos (its build in the fourth field); public #785.
