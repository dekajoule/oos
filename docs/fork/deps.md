# Downloaded sources of the image

Every source archive OOS builds from is listed once, in `rootfs/deps.lock`: name, version, SHA-256, URL (and, where
the URL's directory has no listing, a page that lists the releases). No build script carries a version or a checksum
of its own.

- Every build script that downloads a source reads its lines through `rootfs/deps.sh`: `rootfs/build-busybox.sh`
  (BusyBox, with `rootfs/busybox.config`), `rootfs/build-dropbear.sh` (Dropbear), `rootfs/build-sftp-server.sh`
  (OpenSSH, `sftp-server` only), `rootfs/build-nft.sh` (libmnl, libnftnl, nftables), `rootfs/build-kexec.sh`
  (kexec-tools), `rootfs/build-fsck.sh` (e2fsprogs), `rootfs/build-wlan-tools.sh` (wpa_supplicant, libnl,
  OpenSSL's libcrypto), `gpu/build.sh` (Mesa). `dep_fetch` verifies an existing archive in `rootfs/out/` before
  reusing it.
  If the archive is missing or its SHA-256 differs from the lock, the helper makes up to three transfer attempts
  with no delay between failures. Each attempt allows 20 seconds to connect and 900 seconds for the whole transfer.
  It stages the download beside the cache entry and replaces the entry atomically
  once the new SHA-256 matches. A completed transfer with the wrong checksum stops the build immediately. If all
  transfers fail or the new checksum is wrong, the helper leaves the cache path untouched. A later build can try again.
  An abrupt shutdown can leave hidden `.dep-fetch.*` staging directories. Later builds ignore them. Remove them
  once all builds using that cache have stopped. `dep_stamp` records what a binary was built from
  (`<binary>.stamp`: the deps.lock lines and the content of the build script and of the tree's sources it compiles).
- `boot/build-dev-image.sh` and `boot/unit-hook.sh` build a binary again when it is missing or its stamp no longer
  matches (`dep_stale`), so a version bump or a changed build option takes effect at the next image build without
  deleting anything by hand. Mesa's own build is kept in `rootfs/out/mesa`, stamped with its line; a change of its
  build options in `gpu/build.sh` needs that directory removed.
- `hostapd` is not in the image: `tools/wlan-sim.sh` builds it for the access points of its test, from the same file.
- `wpa_supplicant` is built with one change of its source, a patch in `rootfs/build-wlan-tools.sh`:
  `wpa_config_write_string` (`wpa_supplicant/config.c`) writes a value with a `"` in hex, so that a password or a
  network name with a `"` and a `#` reads back whole (docs/wlan.md 5). `rootfs/wpa-config-roundtrip.c` checks the round
  trip on every build. At a version bump (2.12) check that the hunk still applies at its line and whether upstream
  writes such values safely by itself; drop the patch then.
- `libnl` and `libnl-musl-patch` are not built: `wpa_supplicant` links the `libnl3-static` of the
  Alpine image. The two lines are the files Alpine builds that package from. `rootfs/build-wlan-tools.sh` fetches them
  into `rootfs/out/` for the release and stops when Alpine installs another version.
- What a release has to carry next to its image is listed by `tools/release-sources.sh list`, from this manifest and
  `kernel/base.sha256`; `tools/release-sources.sh check <tag>` compares a release on GitHub with it
  ([THIRD-PARTY-LICENSES.md](../../THIRD-PARTY-LICENSES.md)).
- Not in the manifest: the Rust tool chain (`rust-toolchain.toml`) and the Docker base images (`alpine:3.22` and
  `ubuntu:26.04`, named once in `tools/lib/docker.sh` with their digests), both pinned (below), the kernel base
  archive (`kernel/base.sha256`) and Rust crates (`Cargo.lock`).

## Rust crates

The four crates depend on each other and on the crates of `tools/crates.txt` only: `libc`, and for the update
`ed25519-dalek` (the signature check, in place of our own Ed25519), `sha2` (SHA-256 and SHA-512, in place of our own)
and `miniz_oxide` (the deflate data of an image's ramdisk, in place of our own inflate), with what they pull in
([ADR 0105](../adr/process/0105-the-update-checks-signatures-and-inflates-with-vetted-crates.md)). `tools/check.sh
target` fails on a crate, or a licence of a crate, that the file does not list. The versions are pinned by the
`Cargo.lock` of each crate; a new crate is the maintainer's decision. There is no build with
platform crates any more: the Windows desktop build, which used `minifb` and `windows-sys`, is gone
([ADR 0033](../adr/process/0033-development-on-linux-macos-and-wsl.md)).

## The Rust tool chain and the base images

Both are pinned, so a build takes the same compiler and the same base images until a pull request changes them
([ADR 0045](../adr/process/0045-the-toolchain-and-the-base-images-are-pinned.md)).

- **Rust:** `rust-toolchain.toml` at the root of the tree names the release (`channel`), the components (rustfmt,
  Clippy) and the target of the scope. rustup reads it from the folder of a crate upwards: `cargo` anywhere in the
  tree runs that release, and `rustup toolchain install` in the tree installs it (CI does that; on a computer rustup
  also fetches it when cargo first runs in the tree). Nothing installs Rust inside a container: the Rust programs
  are built on the host.

  To bump: set `channel` to the new release, run `tools/check.sh`, fix what it finds (a new Clippy lint, a changed
  layout of rustfmt), all in one pull request. The weekly run tries the newest stable release against the tree (job
  `canary`) and opens an issue when it fails.
- **Base images:** `OOS_ALPINE` and `OOS_UBUNTU` in `tools/lib/docker.sh` are `name:tag@sha256:<digest>`. Docker takes
  the image by its digest; the tag only says which release that is. The digest is the one of the index for all
  platforms, so the same name serves an arm64 and an x86-64 host. It pins the base image, not what a build installs
  on top: `apt-get install` and `apk add` take the packages of that release as they are on the day of the build.

  The build image helper requires Docker Buildx and checks the OS and architecture of explicitly targeted images
  before using them, including cached images. If a cache entry has the wrong architecture, remove the named tag
  and build again. On x86-64, use the arm64 emulation setup in [Building](../../wiki/Building.md).

  To bump: `docker buildx imagetools inspect alpine:3.22` (and `ubuntu:26.04`) prints the `Digest:` the tag points
  to now. Write it behind the tag, then build the image and run the sims (`boot/build-dev-image.sh`,
  `tools/check.sh sim`); the build images are made again by themselves, their tag is a hash of their Dockerfile. A
  new release of the distribution is the same edit with another tag. Nothing looks for a newer digest by itself.

## Checking for updates

`tools/deps-check.sh` reads each line's release listing and prints the pinned and the newest release (no release
candidates); exit status 1 when one is newer. It only reads public listing pages.

## Updating one

1. Read the release notes of the new version (security fixes, changed build options).
2. Set the version and the URL in its `rootfs/deps.lock` line.
3. Get the SHA-256 from a second source, not only from the downloaded file: OpenSSH's release notes (base64
   SHA256), Alpine's aports or Debian's `.dsc` for the same tarball, or a signature check. Write it into the line.
4. Build: `rootfs/build-<name>.sh` or `gpu/build.sh` (or the next image build, which sees the stale stamp). A wrong
   checksum on a new download stops the build and discards the staged archive.
5. Run the sims that cover it: `tools/fw-sim.sh` and `tools/ssh-sim.sh` (BusyBox, whose new applets
   `rootfs/build-busybox.sh` asks to be written into `rootfs/busybox.applets`), `tools/ssh-sim.sh` (Dropbear,
   sftp-server), `tools/fw-sim.sh` and `tools/ssh-sim.sh` (nft), `tools/wlan-sim.sh` (wpa_supplicant),
   `gpu/test-host.sh` (Mesa), then an image build and the unit checks of the feature (docs/network.md 6, 7).
6. Commit the manifest line (and a build script change, if the new version needs one) with the sources' release in
   the message.

## Pending updates (2026-11-13)

`tools/deps-check.sh` found newer releases that were not taken in this round: libnftnl 1.2.9 -> 1.3.2, nftables
1.1.3 -> 1.1.7, e2fsprogs 1.47.2 -> 1.47.4, wpa_supplicant 2.11 -> 2.12 (check its patch, above), Mesa 26.0.8 ->
26.3.0. Dropbear, OpenSSH, libmnl and kexec-tools were current.
