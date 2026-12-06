Fixed:

- A stalled pinned source download times out so the image build can retry. Each attempt allows 20 seconds to
  connect and 15 minutes for the whole transfer ([Downloaded sources](docs/fork/deps.md)).
