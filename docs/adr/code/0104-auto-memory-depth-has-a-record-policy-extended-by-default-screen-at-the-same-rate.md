# ADR 0104: Auto memory depth has a record policy, Extended by default, Screen at the same rate

- Status: proposed
- Date: 2026-12-07
- Category: code

## Context

With Memory on Auto the hardware source records what `board::dho::hw::settings` chooses: the stock Auto record where
it is short, else 100,000 points (`LIVE_DEPTH`), longer with a trigger delay. From 10 us/div on that record spans 1.0
to 2.5 screens, because `hz::prep` sets the rate from the depth and the 1-2-5 grid of `modify_rate` rounds it down.
At slow time bases the record length then caps the waveform rate: 8 ms per record at 500 us/div, of which 5 ms are on
screen. The 8 ms are computed from the depth and the rate (100,000 points at 12.5 MSa/s), not measured; how far they
limit the waveform rate on the unit is not measured either (ADR 0015).

A record of the screen and the margin of `screen_margin` at the same rate would be shorter, but `hz::prep` gives a
shorter depth another rate, mostly one the SPU dividers cannot make (70,312 points at 500 us/div ask for
14.06 MSa/s). The fork release v0.2.2 of yottabytesolutions/oos added this choice as "Auto memory" (Extended or
Screen) with the rate as an explicit input of the HAL.

## Decision

`Model::auto_depth` chooses the record of Auto depth: Extended (the default, the record of before) or Screen (the
screen and its margin at the rate Extended takes, where that is shorter). The HAL takes such a rate as
`seq::Settings::sample_rate`; `hz::at_rate` refuses a rate the dividers cannot make, and the UI then keeps Extended.

## Alternatives

- **Screen as the new Auto record**, no setting: more records a second at slow time bases for everybody, but a
  register combination not yet seen on the unit would become the default (ADR 0010), and a user who reads past the
  screen in a stopped record would lose that data.
- **A shorter depth from `hz::prep` alone**, choosing depths whose asked rate rounds to Extended's: at most of the
  time bases no such depth near one screen exists, and the margin of `screen_margin` would be lost.

## Consequences

- Screen shortens 30 of the 123 combinations of time base below roll and channel set (1, 2, 4 channels) and keeps the
  rate in each; only the depth, pre/post, segment size and transfer length differ. Not with the LA on (its rate rule
  of `la.md` 3.1 comes after this one), nor in roll and scan, nor with a fixed depth.
- Code that computes the record of a `seq::Settings` asks `seq::record_geometry`, not `hz::prep` with the depth: the
  two differ once `sample_rate` is set.
- `:ACQuire:MDEPth?` answers the captured record; before the first frame it still answers the model's estimate.
- Not yet verified on hardware. If the unit shows the Screen records as expected, a later decision may make Screen the
  default.

## References

- `hal/src/dho/hz.rs` (`at_rate`), `hal/src/dho/seq.rs` (`record_geometry`), `ui/src/board/dho/hw/settings.rs`
  (`screen_record`), `ui/model/src/settings/acquisition.rs` (`auto_depth`).
- docs/protocols/horizontal-config.md 1.9; docs/scpi.md, Acquisition settings.
- Fork release v0.2.2 of yottabytesolutions/oos, "feat(acquire): add Auto memory depth policy".
