Fixed:

- Image builds require Docker Buildx and reject cached build images with the wrong requested architecture.
  The arm64 emulation hint points to the binfmt setup rather than the distribution QEMU package.
- Firewall, SSH and GPU host tests report a skip when the host is not arm64.
