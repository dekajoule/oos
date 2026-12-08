Fixed:

- Startup no longer takes an incomplete read of the OOS data area for an empty one and formats it. After a failed or
  short read, persistent OOS storage stays unavailable and the Data storage warning is shown
  ([Boot](docs/boot.md#oos-start-up-after-the-kernel-rcs)).
