Added:

- Every file of a release, and the source archives its build read, comes with a build-provenance attestation of the
  release workflow; `gh attestation verify` or `tools/release-verify.py` checks a download against it
  ([Installation](wiki/Installation.md)).
