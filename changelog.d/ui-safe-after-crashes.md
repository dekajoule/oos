Changed:

- From the third crash of the scope screen since its last run of ten minutes on, it starts with default settings, so
  a setup that makes it crash at start-up no longer keeps it in a crash loop. The saved setup is set aside as
  `oos-ui.setup.bad` when the card is mounted writable and no update trial is pending; otherwise it stays on the card,
  and that run keeps its settings in RAM only. During an update's trial start nothing changes
  ([exit ledger](docs/memory.md#exit-ledger)).
