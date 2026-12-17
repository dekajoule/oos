Fixed:

- Acquisition: a view keeps the lock to the screen's steps only where a second trial, two seconds after the first,
  keeps it too. One short trial kept it now and then at 4 channels 1 us/div, and such a visit read 10 to 24 % fewer
  records a second than the others ([draw pipeline, step 3d](docs/draw-pipeline-plan.md#step-3d-the-locked-cadence)).
