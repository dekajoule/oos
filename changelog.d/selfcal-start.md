Fixed:

- A self-calibration started after another one was saved from the command line measures against that newest set;
  before, it ran on the tables oos-ui had read at its start, and its result was refused only at the end. From the
  second press of Start until the run's first progress, the top bar shows CAL and Status shows `starting ...`
  ([Self-calibration](wiki/First-Steps.md)).
