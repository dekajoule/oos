Added:

- `tools/bench-power.sh cycle --until-up` (also `on`) restarts the scope and returns as soon as it can be used again:
  about 20 s instead of the 37 s of `--until-started`, which stays for trial starts. It exits 3 when the start-up ended
  in `abort`, a trial was rolled back or an update started by kexec was not installed. The tool is stricter about
  wrong uses: `--wait` only with `cycle` (0 to 300 s), `--to-stock` and `--force` only where a cut follows,
  `--timeout` only with a wait; a restart that may not have been sent is settled by the boot id
  ([Device testing](docs/device-testing.md#power-at-the-bench)) (unit).
