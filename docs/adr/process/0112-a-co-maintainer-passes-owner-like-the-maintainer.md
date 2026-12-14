# ADR 0112: A co-maintainer named in a repository variable passes `owner` like the maintainer

- Status: proposed
- Date: 2026-12-08
- Category: process

## Context

The status `owner` of `tools/pr-gate.sh` (ADR 0038, ADR 0039) passes for the maintainer's own pull requests, the
development agent's, Dependabot's that only move the commits of actions, and every other one once the maintainer has
approved its newest commit. Since 2026-12-08 a collaborator with write access works on the tree as a co-maintainer.
Each of their pull requests, and each pull request of an outside contributor they look after, waited for a click of
the maintainer, though the maintainer means them to merge on their own and to manage pull requests in general.

ADR 0036 named this case: "worth a second look when a second maintainer joins".

## Decision

- The repository variable `OOS_CO_MAINTAINERS` lists the co-maintainers' GitHub logins, separated by commas or
  spaces; empty or unset, there are none. The workflows that run `tools/pr-gate.sh` (`gate.yml`, `gate-review.yml`)
  pass it on. Logins are compared whole and without regard to case, as GitHub compares them.
- `owner` passes for a pull request whose author is a co-maintainer, from a branch of this repository ("pull request
  of a co-maintainer (OOS_CO_MAINTAINERS)").
- `owner` passes for any other pull request, an outside contributor's from a fork included, when a co-maintainer has
  approved its newest commit, counted as the maintainer's approval is: the last review of that commit by that person
  that decides something (a reply to a thread does not hide an approval, a dismissed approval does not count)
  ("approved by a co-maintainer (OOS_CO_MAINTAINERS)"). A co-maintainer's approval has the same weight for `owner`
  as the maintainer's.
- When the last deciding review of the newest commit by the maintainer or by a co-maintainer asks for changes,
  `owner` stays pending, whatever the others approved, and also for a co-maintainer's own pull request. The
  maintainer's own, the development agent's and Dependabot's pull requests are answered as before.
- The label `hold` keeps `owner` pending for every pull request, a co-maintainer's included. `waited`, `unit`,
  `review` (Copilot's threads), `test` and `compare` are not changed: a co-maintainer's pull request waits 24 or 72
  hours, needs a run on a unit for the hardware paths, and Copilot's review answered, like anybody's.
- The maintainer can revoke it at any time by clearing the repository variable
  (`gh variable delete OOS_CO_MAINTAINERS` or setting it empty); the next run of the gate, at the latest within a
  quarter of an hour, sets `owner` back to pending wherever it passed only through a co-maintainer.

## Alternatives

- **A required approval for everyone in the ruleset** (ADR 0036). It would make the maintainer's own pull requests
  wait for the co-maintainer, and the agent's for a person.
- **The logins in `tools/pr-gate.sh` or in `CODEOWNERS`.** Every change would be a pull request that waits 72 hours
  and needs the maintainer's merge; revoking would not be immediate. A variable is changed by an administrator only.
- **Only the co-maintainer's own pull requests.** Outside contributions would still wait for the maintainer, who
  wants the co-maintainer to look after them too.

## Consequences

- A co-maintainer can merge their own pull requests and approve and merge others' once the other checks pass, without
  the maintainer. The checks and Copilot's review stay the brake; the maintainer's brakes are `hold`, a request for
  changes of the newest commit, and clearing the variable.
- The Auto-merge workflow does not ask for the merge of a co-maintainer's pull request: they merge by hand, or switch
  auto-merge on themselves.
- The rules of the repository (`.github/`, `tools/`, `docs/adr/`) can be changed by a co-maintainer too; a pull request
  that does so still waits (ADR 0031) and is seen.
- Worth a second look when a co-maintainer's merge has to be reverted, or when a second co-maintainer joins and the
  parts they look after should be told apart (`CODEOWNERS`).

## References

ADR 0031, ADR 0036, ADR 0038, ADR 0039, `tools/pr-gate.sh`, `.github/workflows/gate.yml`,
`.github/workflows/gate-review.yml`, `tools/tests/test_pr_scripts.py`, [CONTRIBUTING.md](../../../CONTRIBUTING.md).
