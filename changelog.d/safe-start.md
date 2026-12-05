Added:

- `oos-ui --safe` starts with the default setup and sets the card's saved setup aside as `oos-ui.setup.bad`
  (the last three are kept); when it cannot, that start leaves the card's setup as it was. Nothing starts it this way
  yet ([architecture](docs/architecture.md#automatic-startup-setup-storage)).
