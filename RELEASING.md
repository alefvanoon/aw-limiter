# Releasing aw-limiter

## Before tagging

1. Review the open issues and the [manual desktop test matrix](docs/manual-test-matrix.md). Keep every untested desktop and browser path marked as pending.
2. Update the package version in `Cargo.toml` and `Cargo.lock`.
3. Move the completed `CHANGELOG.md` entries from `[Unreleased]` to a dated `X.Y.Z` section; the tag workflow verifies the version heading and empty `[Unreleased]` section.
4. Run the checks in [CONTRIBUTING.md](CONTRIBUTING.md), including the install smoke test and browser tests.
5. Commit the release preparation and confirm the CI workflow is green on the commit.

## Publish a release

Push a version tag matching the package version:

```sh
git tag vX.Y.Z
git push origin vX.Y.Z
```

The tag job builds with the Rust toolchain pinned in `.github/workflows/ci.yml`, separately from the floating stable and MSRV checks. CI reruns the Rust floor/stable checks, web/bridge checks, dependency advisory/license policy, generic X11 runtime tests under Openbox/Xvfb, i3 scratchpad and daemon-recovery tests under Xvfb, headless Sway/XWayland IPC and restoration, and a headless Hyprland/native-Wayland window test before creating the GitHub release. The Hyprland job pins the compositor revision and tests its real IPC against a native Wayland client; it uses Hyprland's test-only headless launch mode and does not verify rendering, input devices, or a full interactive desktop. The Sway job exercises the compositor's real IPC and XWayland path; it does not verify native Wayland application metadata. The workflow builds a Linux x86_64 GNU archive containing both binaries, `BUILD_INFO.txt` with the package version, source revision, target, rustc and Cargo versions, the KWin bridge, the Brave extension, project and installation documentation, the third-party Rust dependency inventory (`THIRD_PARTY_LICENSES.tsv`), the applicable dependency license texts and notices (`THIRD_PARTY_NOTICES.html`), and the user service unit. The GNOME Shell prototype remains in the source repository and is omitted until a Shell major has been runtime-tested and listed in its metadata. CI publishes the archive with generated release notes and a SHA-256 checksum.

The archive is not a universal Linux binary: it targets `x86_64-unknown-linux-gnu`, is built on Ubuntu 22.04, and CI rejects glibc symbol requirements above 2.35. Users on other architectures or libc implementations can build from source with the committed lockfile. Runtime support must follow the compatibility matrix; successful CI does not establish that a desktop backend works in a live session.

## Verify the published asset

Download the archive and `SHA256SUMS` from the release page, then verify it before extracting:

```sh
sha256sum --check SHA256SUMS
tar -xzf aw-limiter-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz
```

Follow the included README and [`docs/install.md`](docs/install.md) for user installation and desktop bridge setup.
