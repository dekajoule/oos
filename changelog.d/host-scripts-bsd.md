Fixed:

- The host scripts (`ui/tools/layout-check.sh`, `tools/deps-check.sh`, `tools/device-deploy.sh`,
  `tools/scope-binaries.sh`, the build scripts) take the hash tool the computer has, so they also find one on OpenBSD
  and NetBSD, which have neither `sha256sum` nor `shasum`; `tools/deps-check.sh` no longer needs `sort -V`, which
  their sort lacks. The digests are the same as before. The idea comes from the fork yottabytesolutions/oos (0.2.2)
  ([Building](wiki/Building.md)).
