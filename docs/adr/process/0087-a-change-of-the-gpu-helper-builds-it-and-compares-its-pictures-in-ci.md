# ADR 0087: A change of the GPU helper builds it and compares its pictures in CI

- Status: proposed
- Date: 2026-11-29
- Category: process

## Context

ADR 0040 lets a pull request run only the parts its changed files can reach. It counts the GPU helper (`gpu/`) with
the documents and the host tools: it builds nothing. The helper's own check, `gpu/test-host.sh`, draws every script of
`ui/tests` on the CPU and with the helper (Mesa's software renderer in an arm64 container) and compares the pictures.
It ran only in the local layer `sim` of `tools/check.sh`, which CI does not run.

So a pull request that broke `gpu/oos-gpu.c` merged green. The change of how map textures are uploaded (pull request
#673) touched only `gpu/oos-gpu.c`, and CI checked none of it.

## Decision

A change of `gpu/`, of what oos-ui sends the helper (`ui/src/gpu.rs`), of the scripts it draws (`ui/tests/`), of a
kernel (`ui/src/board/*/kernels.rs`, `dsp/src/kernels.rs`, ADR 0083), or of how the checks run (the workflow,
`tools/ci-parts.sh`, `tools/lib/docker.sh`), runs the job `gpu` on an arm64 runner: oos-ui is built for the scope,
`gpu/test-host.sh` compares the helper's pictures with the CPU's, and `cargo test --bin oos-ui kernels` compares the
arm64 kernels with their portable reference. On the x86-64 runners of the other jobs a family's kernels are the
reference itself, so this is the only place where CI compares them.
The required check `test` waits for it.

## Alternatives

- Run the layer `sim` in CI: it also needs the sims' builds and qemu, which the job `check` does not have
  (`tools/check.sh`).
- Run `gpu/test-host.sh` on an x86 runner: its arm64 container then runs under emulation.

## Consequences

- `tools/ci-parts.sh` prints `gpu=true` for such a change, and wherever CI runs every part
  (`tools/ci-parts.sh --all`).
- A missing tool (Docker, the Rust target) fails the job; it does not skip.
- A pull request that touches only `gpu/` takes as long as the job `gpu`, where it took seconds before. One that
  changes a script of `ui/tests/` or a kernel waits for it too.
- Amends ADR 0040 (the GPU helper builds nothing). ADR 0040 keeps its text.

## References

- `.github/workflows/ci.yml` (job `gpu`), `tools/ci-parts.sh`, `tools/tests/test_ci_parts.py`
- `gpu/test-host.sh`, `ui/src/board/dho/kernels.rs`
- ADR 0020, ADR 0040, ADR 0083
