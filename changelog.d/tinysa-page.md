Added:

- A TinySA page under Analysers shows the trace of a TinySA Ultra spectrum analyser on a USB port, or a mirror of its
  screen, with a start and stop frequency, a number of points and a continuous refresh; `:VIEW TINYsa` opens it
  ([Features](wiki/Features.md)). Not yet tried on a scope; the client ran against a TinySA on a Mac.
- The TinySA menu also sets the resolution bandwidth (RBW), the attenuator and the LNA; they are sent to the TinySA
  before every sweep (`:TINYsa:RBW`, `:TINYsa:ATTenuation`, `:TINYsa:LNA`).
