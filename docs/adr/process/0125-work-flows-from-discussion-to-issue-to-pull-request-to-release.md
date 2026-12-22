# ADR 0125: Work flows from a discussion to an issue, a pull request, main and a release, and each place has one job

- Status: accepted (2026-12-22, by the maintainer, without the 72-hour wait of ADR 0031; in force since that day,
  and an objection is an issue or a reply in discussion #586 and can change it)
- Date: 2026-12-22
- Category: process

## Context

OOS has every place GitHub offers: discussions with categories (Q&A, Ideas, Polls, Roadmap & Architecture,
Announcements), issue forms, labels, milestones, pull requests, releases and the forum thread. What each place is for
was never written down, so they were used unevenly. A count on 2026-12-22:

- None of the last 100 merged pull requests had a milestone. Only 2 of the 82 open issues had one: the issues that
  describe milestones M5 and M6 themselves.
- 15 of the last 100 merged pull requests closed an issue. Most of the development agent's pull requests named none.
- 34 of the 82 open issues had no `type/` label. None was assigned to anyone.
- The issue chooser sent questions to the forum, although the discussions have a Q&A category.
- Discussion #586 (roadmap and working together) asked how parallel work, work from forks and decisions should run.
  Its replies asked for a pull request template for work from a fork, for "in progress until its author says it is
  ready", and for a way for users to say what they want first.

So someone from outside could not see where the project is heading, what is being worked on, or where to put a wish,
and the roadmap had no link to the work that serves it.

## Decision

Each place has one job, and work moves through them in one direction:

1. **Discussion: talk.** Questions (Q&A), ideas (Ideas), polls (Polls), roadmap and architecture topics. Anyone with
   a GitHub account can open one, and votes are a 👍 (an upvote) on it. A discussion is not a piece of work. When
   something in it is agreed, it becomes one or more issues ("Create issue from discussion"), and the discussion links
   them. A decision that others will build on also becomes a decision record (this directory), through a pull request.
2. **Issue: one piece of work.** It comes from an issue form. The problem and wish forms set its type (`type/fix`,
   `type/feat`); a report from a scope (`hardware`) and a task (`agent-ready`) get theirs when a maintainer looks at
   them. Its areas are labels. It gets the milestone of the goal it serves, if it serves one. Whoever takes it is assigned, or says so on the issue. A 👍 on
   an issue is a vote; the list sorted by 👍 is one of the inputs when the maintainers set the order of the roadmap.
3. **Milestone: one goal of the roadmap.** Its description says the goal and when it is done. Its issues show the
   progress. A new goal gets no issue of its own that describes it: the milestone does that. Releases are not
   milestones; a release is cut from main when the maintainers decide it (step 6).
4. **Pull request: one change.** It names its issue in its description: `Closes #N` when it finishes it, `Refs #N`
   when it is a part of it. A pull request without an issue is fine for a small fix, documentation, CI and dependency
   updates, and says `Issue: none` and why. It gets the milestone of the issue it closes by itself
   (`tools/pr-labels.sh`). Work in a fork counts as in progress until its author says it is ready; whoever brings it
   in asks the author first, takes it from a release of the fork, and credits the author in the pull request.
5. **Main.** A pull request enters main squashed after its checks and its review, as ADR 0031, ADR 0038 and ADR 0039
   say. Nothing else changes here.
6. **Release.** Tagged from main. A release candidate is announced in the forum thread and in the discussions
   (Announcements); `CHANGELOG.md` comes from `changelog.d/`.

The README opens with where these places are and how to report, wish and vote (pull request #1244). CONTRIBUTING.md (How work flows) and
AGENTS.md say the same for people and agents. The pull request template asks for the issue, what the change touches
(UI, DSP, SCPI, hardware path), which real signal checked a measurement or a decoder, and before and after pictures of
a change on the screen.

## Alternatives

- **A project board.** It shows the same as milestones and labels, in one more place that has to be kept current. It
  is worth a second look when more than a few people take work at once.
- **Milestones per release.** Releases are cut when main is ready, not when a list is done; a release milestone would
  hold work back or be moved every time.
- **Require an issue for every pull request, checked by the gate.** Too much for a one-line fix or a dependency
  update. The template asks for it, and the gate may check it later if `Issue: none` turns out to be overused.

## Consequences

- From outside, the README shows the goals and their progress, the open work and the talk, and links to report,
  wish and vote.
- The development agent opens or names an issue for larger work and writes `Closes #N` or `Refs #N`; a pull request
  that closes an issue of a milestone moves that milestone's progress.
- The open issues need one pass: a `type/` label each, and the milestone where one fits. Issues that are really
  questions or ideas move to the discussions. Done on 2026-12-22: every open issue has a type, and the goals got
  milestones M7 (fast display), M8 (measurements you can trust), M9 (analog accuracy), M10 (safe install and update)
  and M11 (more models), next to M5 and M6.
- Worth a second look: when the share of pull requests with `Issue: none` stays high, or when the milestones stop
  telling where the project is.

## References

- Discussion #586 (roadmap and working together), with the replies of mj1911 and wasimlhr.
- ADR 0031 (every change enters main through a pull request), ADR 0038, ADR 0039, ADR 0112.
- `README.md`, `CONTRIBUTING.md` (How work flows), `AGENTS.md`, `.github/PULL_REQUEST_TEMPLATE.md`,
  `.github/ISSUE_TEMPLATE/config.yml`, `tools/pr-labels.sh`.
