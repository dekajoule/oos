Fixed:

- A power loss during the very first start of OOS, while it formats its data area, no longer leaves persistent OOS
  storage unavailable for good: the next start finishes the format. Anything in the area that the format did not
  write is still left alone ([Boot](docs/boot.md#oos-start-up-after-the-kernel-rcs)).
