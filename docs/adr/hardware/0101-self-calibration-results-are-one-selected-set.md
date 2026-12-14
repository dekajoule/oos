# ADR 0101: The self-calibration's results are one set, selected by a record that is written last

- Status: proposed
- Date: 2026-12-06
- Category: hardware

## Context

The self-calibration writes three files that belong together: `cal_adc.hex`, `cal_afe_zero.hex` and `cal_vertical.hex`
(`docs/protocols/self-cal.md` 7.2). Up to now OOS replaced them one by one in `/oos/cal`, each atomically, with a
rollback of the others when a later rename failed. Separate renames are not one step: a power cut between two of them
leaves files of two runs, and the readers then combine an ADC table of one run with the front-end tables of another.
The scope is switched off at the mains, so a cut at any moment is the normal case. Older releases read the flat files
of `/oos/cal`, and a unit may go back to one.

## Decision

The three files are published as one complete set in a new folder `/oos/cal/set-NNNN`, synced and read back through
the one check every reader uses (`calfile::check`), and only then selected by a small record, `/oos/cal/selected`
(temporary file, fsync, rename, directory fsync). Readers resolve OOS's files through the record only; without a
record they read the flat files as before. The flat files are never written or removed again.

## Alternatives

- Keep the flat files and add a journal of the renames, finished at the next start: the start would write
  calibration files before it calibrates anything, and a fault in the journal could leave a mix as well.
- Copy the flat files into a first set at the first start: a write at every first start of a new release for no new
  result; the first publication makes the first set from its own results instead.

## Consequences

- After a cut, a start finds the set before or the new one; it never finishes a publication. Set folders no record
  names are removed by the next publication; the selected set and the one before it are kept.
- A set is complete: files the run did not measure are copied from the copies in use, which pins their values. A
  later change of a factory file in `/rigol/data` (a stock self-calibration) is no longer seen for those files until
  the next OOS run publishes again.
- Going back to an older release brings back the flat files, the calibration of the time before the first set.
- A new file of the self-calibration joins `SET_FILES` and the check.

## References

`hal/src/dho/calfile.rs` (`SET_FILES`, `check`, `selection`, `current`, `publish`),
`hal/src/dho/calfile/set_tests.rs`, `docs/protocols/self-cal.md` 7.3.
