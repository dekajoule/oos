# ADR 0127: CI tests the host tools in parallel, only for more than documents, and the gate's clock runs hourly

- Status: accepted (2026-12-25, asked for by the maintainer, merged without the 72-hour wait of ADR 0031; an
  objection is an issue and can change it)
- Date: 2026-12-25
- Category: process

## Context

Measured on 2026-12-25 over the 39 CI runs of pull requests and 12 pushes to main since 2026-12-18: a job waited 2 s
for a runner (median), a pull request's run took 4 min 13 s (median, at most 13 min). The job that ended last was
`compare` in 22 runs and `files` in 14.

- `files` took 3 min 24 s (median), for a pull request of documents too: 2 min 18 s of it were the 55 files of
  `tools/tests`, run one after the other by `unittest discover`. Most of them wait for the shell scripts they start,
  not for the processor. ADR 0040 ran them "in the job `files` for every pull request".
- `compare` took 4 min 48 s (median). Its live run (ADR 0053) took 150 to 300 s of it, because it built the test
  program of oos-ui with full debug information; the job `check` builds the same tests with line tables only.
- On a Mac, `tools/check.sh test:tools` took more than 20 minutes, 14 of them for `test_kexec_install_start.py`:
  macOS checks every newly written program the first time it runs (0.1 to 0.25 s), and the test wrote ten small
  programs anew for each of its 620 cases.
- The gate ran every quarter of an hour, 661 runs in a week. Its events (a change of a pull request, CI done, a
  review) answer within a minute or two; the schedule is only needed for the waits of ADR 0031 that run out
  without an event.

## Decision

- **The tests of the host tools are a job of their own, `tools`, and run in parallel.** `tools/check.sh test:tools`
  starts one process for each file of `tools/tests`, twice as many at once as there are processors, and prints
  the whole output of a file that fails.
- **`tools` runs for every pull request that changes more than documents** (`*.md`, `docs/`, `wiki/`,
  `changelog.d/`, the licences; `tools/ci-parts.sh`, output `tools`), and on main. None of those tests reads a
  document; the one that reads every tracked file, `test_no_windows_code.py`, runs in `files` for every pull
  request as well. This amends ADR 0040.
- **The live run of `tools/compare-base.sh` builds with line tables only** (`CARGO_PROFILE_TEST_DEBUG`, unless it
  is set): 134 s to 68 s on a laptop, with the same files.
- **The tests write the programs they fake once for a test**, and each case sets their exit codes in the
  environment (`test_kexec_install_start.py`).
- **The gate's schedule runs once an hour** instead of every quarter of an hour. Of ADR 0112: a co-maintainer
  removed loses `owner` at the next run, at the latest within an hour.

## Alternatives

- **A build cache for `compare` and `scope`.** The caches of `check` hold only what the crates depend on, 18 to 46
  MB, because OOS has almost no dependencies; the crates themselves are built again after every checkout. It would
  save next to nothing.
- **Splitting the comparison into two jobs** (pictures and register sequences, the live run). Would save about two
  minutes more, but the required check `compare` and the artifacts `tools/pr-gate.sh` reads would have to follow;
  worth a second look when `compare` is again the slowest job by far.
- **Skipping the tool tests for changes of the crates.** Some of them read the crates (`test_flicker_meter.py`,
  `test_case_table_covers_the_receiver_flags`); only documents are left out.

## Consequences

- A pull request of documents is checked in about half a minute again, as ADR 0040 meant; one of the host tools
  runs `files` and `tools` side by side.
- A new test in `tools/tests` that reads a document of the tree has to run in `files` too, like
  `test_no_windows_code.py`, or the change of that document is not tested before main.
- The tests of `tools/tests` run at the same time: one must not use a fixed path outside its temporary directory.
  All 55 files passed side by side on a Mac and in CI on 2026-12-25.
- A wait of ADR 0031 that ran out is answered within an hour instead of a quarter of an hour.

## References

ADR 0020, ADR 0031, ADR 0040, ADR 0053, ADR 0112, `.github/workflows/ci.yml`, `.github/workflows/gate.yml`,
`tools/ci-parts.sh`, `tools/check.sh`, `tools/compare-base.sh`, `tools/tests/test_ci_parts.py`,
`tools/tests/test_kexec_install_start.py`.
