Fixed:

- Card aliases and custom update targets now receive the same device identity checks
  ([Installation](wiki/Installation.md)).
- Host card installation, restore and boot selection keep using the validated card if its path changes during the
  operation ([Boot medium](docs/boot.md#medium)).
  With `--execute`, the installer and boot selector need write access to the target from the start, even when
  nothing would be written.
