Added:

- `tools/sdcard-clone.sh` runs on Linux too: `list`, `read`, `write`, `verify` and `fit` take the card as `sdX` or
  `mmcblkN`, with the same safety as on macOS. Its check after a write reads the card itself, not what the computer
  still holds of it, and stops while a partition of the card is mounted
  ([Installation](wiki/Installation.md#backing-up-and-cloning-the-card)).
