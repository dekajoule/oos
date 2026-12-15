Changed:

- Update (security hardening): a release statement is taken only in the exact form the release job writes, lowercase
  hex digits and one space in `rsig`; a package whose statement is spelled any other way is refused as malformed
  instead of being shown as a release ([update.md](docs/update.md#release-statement)).
