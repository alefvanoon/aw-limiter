# Releasing aw-limiter

## Before tagging

1. Review the open issues and the [manual desktop test matrix](docs/manual-test-matrix.md). Keep every untested desktop and browser path marked as pending.
2. Update the package version in `Cargo.toml` and `Cargo.lock`.
3. Move the completed `CHANGELOG.md` entries from `[Unreleased]` to a dated `X.Y.Z` section; the tag workflow verifies the version heading and empty `[Unreleased]` section.
4. Run the checks in [CONTRIBUTING.md](CONTRIBUTING.md), including the install smoke test and browser tests.
5. Commit the release preparation and confirm the CI workflow is green on the commit.

## Rehearse the build

Run the CI workflow manually on the prepared branch before tagging. A branch
dispatch runs all checks and native Ubuntu 22.04 builds on x86_64 and arm64.
Download the two Linux workflow artifacts for inspection. Each build checks
the ELF architecture and glibc 2.35 floor, includes dependency licenses, and
tests installation, replacement, Brave registration and removal in an isolated
home from the extracted archive. The GNOME prototype stays source-only.
Keep the first paragraphs of each dated changelog entry suitable for users.
The notes generator stops at the first third-level heading.

## Publish a release

Use the exact version from Cargo metadata, including any prerelease suffix.
For example, after a successful rehearsal of the intended commit:

```sh
git tag -a v0.1.0 -m 'aw-limiter 0.1.0'
git push origin refs/tags/v0.1.0
```

The tag push reruns the checks. The publishing job combines both native
archives, the Brave ZIP and KWin package, generates the Arch PKGBUILD with
both archive hashes, produces SHA256SUMS and attests every asset. Only this
job can write releases. Versions with a hyphen such as `0.2.0-rc.1` are
marked as prereleases and excluded from Latest. Manual runs never publish.
If a job fails, inspect the logs before retrying. Do not move a public tag.

## Verify the published assets

In an empty directory with GitHub CLI installed:

```sh
gh release download v0.1.0 --repo alefvanoon/aw-limiter
gh attestation verify SHA256SUMS --repo alefvanoon/aw-limiter
sha256sum --check SHA256SUMS
```

Follow [the installation guide](docs/install.md). Check the release notes,
asset names and prerelease status on GitHub. Publishing the recipe on
GitHub does not submit it to the Arch User Repository.
