Fixed:

- The Bus view keeps its rows during a deep decode and counts completed bytes once, independently of drawing credit
  and final STOP rereads with known identity
  ([Protocol modules](docs/protocol-modules.md#the-view-and-its-memory)).
