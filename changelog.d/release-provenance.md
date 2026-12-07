Added:

- The files a release build makes, and the pinned source archives it read, come with a build-provenance attestation
  of the release workflow at the release's tag (not the attached bundle and not the Ubuntu source packages, which are
  added by hand); `gh attestation verify` or `tools/release-verify.py` checks a download against it
  ([Installation](wiki/Installation.md)).
